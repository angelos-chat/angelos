package tech.route.angelos.android.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.layout.layout
import tech.route.angelos.android.R
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.BotRowItem
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.isHot
import tech.route.angelos.android.model.launchOpenBotChat
import tech.route.angelos.android.model.selectBot

private val BOT_ROW_BALL_SIZE = 58.dp
private val BOT_ROW_CELL_WIDTH = 64.dp

/** The bot row's key as the chat list's first item; a saved anchor on it means "the top". */
internal const val BOT_ROW_LIST_KEY = "chat-list-bot-row"

/**
 * Widen an item past its list's horizontal content padding ([each] side), so a row placed
 * inside the chat list still scrolls edge to edge as it did above the list.
 */
internal fun Modifier.bleedHorizontally(each: Dp): Modifier = layout { measurable, constraints ->
    if (!constraints.hasBoundedWidth) {
        val placeable = measurable.measure(constraints)
        return@layout layout(placeable.width, placeable.height) { placeable.place(0, 0) }
    }
    val extra = each.roundToPx()
    val width = constraints.maxWidth + 2 * extra
    val placeable = measurable.measure(constraints.copy(minWidth = width, maxWidth = width))
    layout(constraints.maxWidth, placeable.height) { placeable.place(-extra, 0) }
}

/**
 * Horizontally scrollable bot avatar row, the first item of the chat list on Chats only (spec
 * §4), so it scrolls away with the chats. Uses stable gateway-qualified IDs and never reorders
 * items for active states.
 */
@Composable
internal fun BotAvatarRow(
    items: List<BotRowItem>,
    chat: ChatController,
    canCreate: Boolean,
    onNewBot: () -> Unit,
    onInspectRoutines: (RosterBot) -> Unit,
    modifier: Modifier = Modifier,
) {
    val bgCutout = AngelosTheme.colors.window
    val scroll = rememberLazyListState()
    LazyRow(
        state = scroll,
        modifier = modifier
            .fillMaxWidth()
            .scrollFades(scroll)
            .testTag("bot-avatar-row"),
        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        items(items, key = { it.id }) { item ->
            BotAvatarRowCell(
                item = item,
                bgCutout = bgCutout,
                chat = chat,
                onInspectRoutines = { onInspectRoutines(item.bot) },
            )
        }
        item(key = "bot-row-new") {
            NewBotRowCell(
                enabled = canCreate,
                onClick = onNewBot,
            )
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun BotAvatarRowCell(
    item: BotRowItem,
    bgCutout: androidx.compose.ui.graphics.Color,
    chat: ChatController,
    onInspectRoutines: () -> Unit,
) {
    var menuExpanded by remember { mutableStateOf(false) }
    val colors = AngelosTheme.colors
    val openLabel = stringResource(R.string.bot_action_open_chat)
    val actionsLabel = stringResource(R.string.bot_row_actions_label)
    val workingLabel = stringResource(R.string.bot_status_working)
    val needsYouLabel = stringResource(R.string.bot_status_needs_you)
    val unreadLabel = stringResource(R.string.bot_status_unread)
    val openStateLabel = stringResource(R.string.bot_status_open)
    val hot = remember(item.status) { item.status.isHot }

    val a11yDescription = remember(item.displayName, item.status, workingLabel, needsYouLabel, unreadLabel, openStateLabel) {
        buildList {
            add(item.displayName)
            if (item.status.working) add(workingLabel)
            if (item.status.needsYou) add(needsYouLabel)
            if (item.status.unread) add(unreadLabel)
            if (item.status.open) add(openStateLabel)
        }.joinToString(", ")
    }

    Box(modifier = Modifier.width(BOT_ROW_CELL_WIDTH)) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(top = 4.dp)
                .combinedClickable(
                    onClick = { chat.launchOpenBotChat(item.bot) },
                    onClickLabel = openLabel,
                    onLongClick = {
                        chat.selectBot(item.bot)
                        menuExpanded = true
                    },
                    onLongClickLabel = actionsLabel,
                )
                .semantics(mergeDescendants = true) {
                    contentDescription = a11yDescription
                }
                .testTag("bot-row-item-${item.id}"),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(7.dp),
        ) {
            BotBallWithStatus(
                bot = item.bot,
                size = BOT_ROW_BALL_SIZE,
                status = item.status,
                bgCutout = bgCutout,
            )
            Text(
                text = item.displayName,
                fontSize = 11.5.sp,
                lineHeight = 14.sp,
                color = if (hot) colors.text else colors.muted,
                fontWeight = if (hot) FontWeight.Medium else FontWeight.Normal,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                textAlign = TextAlign.Center,
                modifier = Modifier
                    .fillMaxWidth()
                    .clearAndSetSemantics {},
            )
        }

        BotContextMenu(
            bot = item.bot,
            expanded = menuExpanded,
            onDismiss = { menuExpanded = false },
            chat = chat,
            onInspectRoutines = onInspectRoutines,
        )
    }
}

@Composable
private fun NewBotRowCell(
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val colors = AngelosTheme.colors
    val newBotDescription = stringResource(R.string.chat_new_bot)
    val newShortLabel = stringResource(R.string.bot_row_new)
    val ringColor = colors.muted.copy(alpha = if (enabled) 0.70f else 0.35f)
    val contentColor = colors.muted.copy(alpha = if (enabled) 1f else 0.45f)

    Column(
        modifier = Modifier
            .width(BOT_ROW_CELL_WIDTH)
            .padding(top = 4.dp)
            .clickable(
                enabled = enabled,
                role = Role.Button,
                onClickLabel = newBotDescription,
                onClick = onClick,
            )
            .semantics(mergeDescendants = true) {
                contentDescription = newBotDescription
            }
            .testTag("bot-row-new"),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        Box(
            modifier = Modifier
                .size(BOT_ROW_BALL_SIZE)
                .clip(CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            Canvas(Modifier.size(BOT_ROW_BALL_SIZE)) {
                val strokePx = 1.5.dp.toPx()
                val dash = 4.dp.toPx()
                val gap = 3.dp.toPx()
                drawCircle(
                    color = ringColor,
                    radius = (size.minDimension - strokePx) / 2f,
                    style = Stroke(
                        width = strokePx,
                        pathEffect = PathEffect.dashPathEffect(floatArrayOf(dash, gap), 0f),
                    ),
                )
            }
            Icon(
                imageVector = Icons.Filled.Add,
                contentDescription = null,
                tint = contentColor,
                modifier = Modifier.size(22.dp),
            )
        }
        Text(
            text = newShortLabel,
            fontSize = 11.5.sp,
            lineHeight = 14.sp,
            color = contentColor,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            textAlign = TextAlign.Center,
            modifier = Modifier
                .fillMaxWidth()
                .clearAndSetSemantics {},
        )
    }
}
