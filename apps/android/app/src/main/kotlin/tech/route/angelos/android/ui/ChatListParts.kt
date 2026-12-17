package tech.route.angelos.android.ui

import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyItemScope
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tech.route.angelos.android.R
import tech.route.angelos.android.designsystem.BusyRing
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.ChatListTab
import tech.route.angelos.android.model.chatListTabs

// The Chats list's tabs, Needs you marks and row keys.


/**
 * A chat row's lazy key wherever the chat is drawn as itself: pinned, recent, scheduled, on its
 * platform's tab or in Needs you. A chat shows in one of them at a time, so moving between them
 * (into Needs you, back when read) keeps the row's composition. A copy elsewhere (a project's, a
 * cron run a platform's chat lists) keys its own.
 */
internal fun sessionRowKey(gatewayId: String, profile: String, sessionId: String): String =
    "gw-$gatewayId-prof-$profile-row-$sessionId"

/** The keys the chat list's content emitted on its last pass, in order: where a restored row is. */
internal class ListKeys {
    var keys: List<Any?> = emptyList()
}

/**
 * Where a saved anchor lands in [keys]: its row's index and offset, or `null` while that row is
 * not listed yet. The bot row ([BOT_ROW_LIST_KEY]) is the Chats list's first item, so an anchor
 * on it means the top, whether or not the row is listed yet.
 */
internal fun anchorTarget(keys: List<Any?>, key: String, offset: Int): Pair<Int, Int>? =
    if (key == BOT_ROW_LIST_KEY) 0 to (if (keys.firstOrNull() == BOT_ROW_LIST_KEY) offset else 0)
    else keys.indexOf(key).takeIf { it >= 0 }?.let { it to offset }

/**
 * The chat list's scope, recording each item's key so a restored anchor finds its index. A key
 * emitted twice (two sources listing one chat the same way) is made unique rather than crash the list.
 */
internal class KeyRecordingScope(private val inner: LazyListScope) : LazyListScope by inner {
    val keys = ArrayList<Any?>()
    private val seen = HashSet<Any>()

    private fun record(key: Any?): Any? {
        if (key == null) {
            keys += null
            return null
        }
        var unique: Any = key
        var copy = 1
        while (!seen.add(unique)) unique = "$key#${++copy}"
        keys += unique
        return unique
    }

    override fun item(key: Any?, contentType: Any?, content: @Composable LazyItemScope.() -> Unit) {
        inner.item(record(key), contentType, content)
    }

    override fun items(
        count: Int,
        key: ((index: Int) -> Any)?,
        contentType: (index: Int) -> Any?,
        itemContent: @Composable LazyItemScope.(index: Int) -> Unit,
    ) {
        val recorded = List(count) { record(key?.invoke(it)) }
        inner.items(count, if (key == null) null else { index -> recorded[index]!! }, contentType, itemContent)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ChatListNavigationBar(
    selected: ChatListTab?,
    chatsAttentionCount: Int,
    messagingAttention: Boolean,
    kanbanNeedsYouCount: Int = 0,
    /** The tabs shown: Kanban only for a gateway whose plugin answered (`chatListTabs`). */
    tabs: List<ChatListTab> = chatListTabs(kanban = false),
    onSettings: () -> Unit = {},
    onSelect: (ChatListTab) -> Unit,
) {
    val labelSize = minOf(12f, 15f / LocalDensity.current.fontScale).sp
    @Composable
    fun barLabel(label: String) {
        Text(label, fontSize = labelSize, maxLines = 1, softWrap = false,
            autoSize = TextAutoSize.StepBased(minFontSize = 6.sp, maxFontSize = labelSize, stepSize = 0.5.sp))
    }
    NavigationBar(modifier = Modifier.testTag("chat-tabs")) {
        for (tab in tabs) {
            val label = stringResource(when (tab) {
                ChatListTab.Chats -> R.string.destination_chats
                ChatListTab.Projects -> R.string.chat_section_projects
                ChatListTab.Telegram -> R.string.chat_tab_telegram
                ChatListTab.Bots -> R.string.destination_bots
                ChatListTab.Kanban -> R.string.chat_tab_kanban
            })
            val icon = when (tab) {
                ChatListTab.Chats -> TopLevelChatsIcon()
                ChatListTab.Projects -> ImageVector.vectorResource(R.drawable.ic_sidebar_folder)
                ChatListTab.Telegram -> Icons.AutoMirrored.Filled.Send
                ChatListTab.Bots -> ImageVector.vectorResource(R.drawable.ic_sidebar_bot)
                ChatListTab.Kanban -> ImageVector.vectorResource(R.drawable.ic_kanban)
            }
            val badgeCount = when (tab) {
                ChatListTab.Chats -> chatsAttentionCount
                ChatListTab.Kanban -> kanbanNeedsYouCount
                else -> 0
            }
            val needsYouDescription = when {
                tab == ChatListTab.Chats && badgeCount > 0 ->
                    pluralStringResource(R.plurals.chat_tab_needs_you, badgeCount, badgeCount)
                tab == ChatListTab.Kanban && badgeCount > 0 ->
                    pluralStringResource(R.plurals.kanban_tab_needs_you, badgeCount, badgeCount)
                else -> null
            }
            NavigationBarItem(
                selected = tab == selected,
                onClick = { onSelect(tab) },
                modifier = Modifier.testTag("chat-tab-${tab.id}")
                    .then(if (needsYouDescription != null) Modifier.semantics { contentDescription = needsYouDescription } else Modifier),
                icon = {
                    BadgedBox(badge = {
                        if (tab == ChatListTab.Telegram && messagingAttention) {
                            val description = stringResource(R.string.chat_messaging_attention)
                            Badge(Modifier.testTag("chat-tab-telegram-dot").semantics { contentDescription = description })
                        } else if (needsYouDescription != null) {
                            Badge(Modifier.testTag("chat-tab-${tab.id}-badge")) {
                                Text(if (badgeCount > 9) "9+" else badgeCount.toString(), Modifier.clearAndSetSemantics {})
                            }
                        }
                    }) { Icon(icon, contentDescription = null) }
                },
                label = { barLabel(label) },
            )
        }
        NavigationBarItem(
            selected = selected == null,
            onClick = onSettings,
            modifier = Modifier.testTag("chat-settings"),
            icon = { Icon(Icons.Filled.Settings, contentDescription = null) },
            label = { barLabel(stringResource(R.string.destination_settings)) },
        )
    }
}

/** An unread reply: a dot in the text colour. */
@Composable
internal fun UnreadDot() {
    Surface(
        modifier = Modifier.size(6.dp).testTag("needs-you-unread"),
        shape = CircleShape,
        color = AngelosTheme.colors.text,
    ) {}
}

/** A turn running now: the busy ring, beside the row's time. */
@Composable
internal fun RunningSpinner() {
    val label = stringResource(R.string.chat_running)
    BusyRing(
        modifier = Modifier.padding(1.dp).semantics { contentDescription = label }.testTag("needs-you-running"),
        size = 14.dp,
    )
}

/** An approval, question or secure input waiting for the user's answer: raised, in the text colour. */
@Composable
internal fun WaitingForYouChip() {
    Surface(
        shape = RoundedCornerShape(8.dp),
        color = AngelosTheme.colors.surfaceAlt,
        contentColor = AngelosTheme.colors.text,
        modifier = Modifier.testTag("needs-you-waiting"),
    ) {
        Text(
            stringResource(R.string.chat_waiting_for_you),
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
            style = MaterialTheme.typography.labelMedium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
