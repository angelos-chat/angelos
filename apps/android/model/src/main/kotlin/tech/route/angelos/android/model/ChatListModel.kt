package tech.route.angelos.android.model

import tech.route.angelos.android.core.CronJobGroup
import tech.route.angelos.android.core.MessagingConversationGroup
import tech.route.angelos.android.core.MessagingGroupKind
import tech.route.angelos.android.core.MessagingRow
import tech.route.angelos.android.core.ProjectGroup
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.isMessagingSource
import tech.route.angelos.android.core.sessionSourceLabel

/** The previous layout's default tab. */
const val ALL_CHATS_TAB = "all"

enum class ChatListTab(val id: String) {
    Chats("chats"), Projects("projects"), Telegram("telegram"), Bots("bots"),

    /** Shown only for a connected gateway whose `kanban` plugin answered ([kanbanTabShown]). */
    Kanban("kanban");

    companion object {
        fun fromSaved(id: String?): ChatListTab = when {
            id.isNullOrBlank() || id == ALL_CHATS_TAB || id == Bots.id -> Chats
            else -> entries.firstOrNull { it.id == id } ?: Telegram
        }
    }
}

/** Why a chat needs you (its row shows one indicator for it); the order is the urgency. */
enum class NeedsYou { Waiting, Running, Unread }

/**
 * What a chat open on this device knows about itself now, from its live events ([SessionMarks]).
 * It decides over the chat's list row, as the row's own status does; a chat not open here has none.
 */
data class ChatAttention(val running: Boolean, val waiting: Boolean, val unread: Boolean, val error: Boolean = false)

/** A chat that needs you, and why. Its row stays where the list puts it (last activity first). */
data class NeedsYouRow(
    /** The profile whose list holds it. */
    val profile: String,
    val summary: SessionSummary,
    val reason: NeedsYou,
    /** Its messaging platform's tab (`telegram`), or `null` for the app's own chats. */
    val platform: String?,
    /** Its row in the platform's section (chat and topic), for a messaging chat. */
    val messaging: MessagingRow? = null,
)

/** One messaging platform's chats on a gateway, newest first. */
data class PlatformRows(
    val source: String,
    val label: String,
    val rows: List<MessagingRow>,
    /** Pinned chats on this platform (core leaves them out of its conversation groups). */
    val pinned: List<MessagingRow> = emptyList(),
    /** Core's grouping (Bot DMs, Groups, Groups with Topics), without the chats shown elsewhere. */
    val conversations: List<PlatformConversation> = emptyList(),
) {
    /** macOS's rule (`SessionSidebarView` `hasComplexGroups`): group only when there is structure to show. */
    val grouped: Boolean get() = conversations.size > 1 ||
        conversations.any { it.group.kind != MessagingGroupKind.DIRECT || it.group.topics.isNotEmpty() }
}

/** A conversation group with the profile it belongs to, so two profiles' groups never share a key. */
data class PlatformConversation(val profile: String, val group: MessagingConversationGroup)

/** [this] without the chats in [hidden]; `null` when nothing is left in it. */
internal fun MessagingConversationGroup.without(hidden: Set<String>): MessagingConversationGroup? {
    val keptRows = rows.filter { it.session.sessionId !in hidden }
    val keptTopics = topics.mapNotNull { topic ->
        topic.rows.filter { it.session.sessionId !in hidden }.takeIf { it.isNotEmpty() }?.let { topic.copy(rows = it) }
    }
    if (keptRows.isEmpty() && keptTopics.isEmpty()) return null
    return copy(rows = keptRows, topics = keptTopics)
}

/** One gateway's input: its list, whether it is connected, and the profile chip chosen for it. */
data class ChatListSource(
    val gatewayId: String,
    val recent: RecentSessions?,
    val connected: Boolean,
    val profileFilter: String?,
)

data class ProjectSidebarEntry(
    val project: ProjectInfo,
    val sessions: List<SessionSummary>?,
    val isStored: Boolean,
    /** The project's own list has older chats: "Load older" reads them. */
    val hasMore: Boolean = false,
    /** How many chats the project holds (the tree's count), shown on its header. */
    val sessionCount: Int? = null,
)

data class ProjectSidebar(
    val profile: ProfileSummary,
    val entries: List<ProjectSidebarEntry>,
    val archivedProjects: List<ProjectInfo>,
) {
    val isEmpty: Boolean get() = entries.isEmpty() && archivedProjects.isEmpty()
}

data class GatewayChatList(
    /** The chats that need you, most urgent first. Their rows stay in their own sections. */
    val needsYou: List<NeedsYouRow> = emptyList(),
    val profiles: List<ProfileSidebarSection> = emptyList(),
    val projects: List<ProjectSidebar> = emptyList(),
    val platforms: List<PlatformRows> = emptyList(),
    val messagingErrors: Map<String, String> = emptyMap(),
) {
    fun showsPlatformHeader(source: String): Boolean = platforms.size > 1 || source != "telegram"
}

data class ChatListView(
    val tab: ChatListTab,
    val gateways: Map<String, GatewayChatList>,
    val chatsAttentionCount: Int,
    val messagingAttention: Boolean,
)

/**
 * A chat needs you when a request waits for an answer, a turn runs, or a reply was not read.
 * Waiting and running require live state. A cached row can still report an unread reply.
 */
fun chatListView(
    sources: List<ChatListSource>,
    attention: Map<SessionRef, ChatAttention>,
    selectedTab: ChatListTab,
): ChatListView {
    var chatsAttentionCount = 0
    var messagingAttention = false
    val gateways = sources.associate { source ->
        val all = source.recent?.profiles.orEmpty()
        val profiles = all.filter { source.profileFilter == null || it.profile.name == source.profileFilter }.ifEmpty { all }
        val shown = Shown(source, profiles, candidates(source, profiles))
        val needs = shown.needsYou(attention)
        chatsAttentionCount += needs.count { it.platform == null && it.reason != NeedsYou.Running }
        if (!messagingAttention) {
            val gatewayCandidates = if (profiles.size == all.size) shown.candidates else candidates(source, all)
            messagingAttention = gatewayCandidates.any { candidate ->
                if (candidate.platform == null) return@any false
                val live = attention[SessionRef(source.gatewayId, candidate.summary.sessionId)]
                (live?.unread ?: candidate.summary.unread) || (source.connected && live?.waiting == true)
            }
        }
        val list = when (selectedTab) {
            ChatListTab.Chats -> {
                GatewayChatList(needsYou = needs.filter { it.platform == null }, profiles = profiles.map { it.chatsOnly() })
            }
            ChatListTab.Projects -> {
                // A project lists chats the recents list may not hold: each is marked in its place too.
                val projects = profiles.map { it.projectSidebar() }
                val marked = projects.flatMap { section ->
                    section.entries.flatMap { it.sessions.orEmpty() }.mapNotNull { summary ->
                        needOf(source, summary, attention)?.let { NeedsYouRow(section.profile.name, summary, it, platform = null) }
                    }
                }.distinctBy { it.summary.sessionId }
                GatewayChatList(needsYou = marked, projects = projects)
            }
            ChatListTab.Telegram -> {
                GatewayChatList(
                    needsYou = needs.filter { it.platform != null },
                    platforms = shown.platformRows(emptySet()),
                    messagingErrors = profiles.mapNotNull { section ->
                        section.messagingError?.let { section.profile.name to it }
                    }.toMap(),
                )
            }
            ChatListTab.Bots, ChatListTab.Kanban -> GatewayChatList()
        }
        source.gatewayId to list
    }
    return ChatListView(selectedTab, gateways, chatsAttentionCount, messagingAttention)
}

private fun ProfileSidebarSection.chatsOnly(): ProfileSidebarSection {
    if (messaging.isEmpty() && messagingError == null &&
        projects.isEmpty() && archivedProjects.isEmpty() && projectGroups.isEmpty()
    ) return this
    return copy(
        messaging = emptyList(), messagingError = null,
        projects = emptyList(), archivedProjects = emptyList(), projectGroups = emptyList(),
    )
}

private fun ProfileSidebarSection.projectSidebar(): ProjectSidebar {
    val archivedIds = archivedProjects.mapTo(HashSet()) { it.id }
    val storedIds = projects.mapTo(HashSet()) { it.id }
    val groups = projectGroups.filter { it.project?.isNoProject == false && it.id !in archivedIds }
        .associateBy { it.id }
    fun sessionsFor(group: ProjectGroup?): List<SessionSummary>? =
        group?.sessions?.sortedByDescending { it.updatedAt ?: it.startedAt ?: 0uL }

    fun entry(project: ProjectInfo, group: ProjectGroup?, isStored: Boolean) = ProjectSidebarEntry(
        project, sessionsFor(group), isStored,
        hasMore = group?.hasMore == true,
        sessionCount = group?.project?.sessionCount?.toInt(),
    )

    val stored = projects.map { entry(it, groups[it.id], isStored = true) }
    val discovered = groups.values.filterNot { it.id in storedIds }.mapNotNull { group ->
        val node = group.project ?: return@mapNotNull null
        val project = ProjectInfo(
            id = node.id, name = group.title, primaryPath = node.path,
            archived = false, folders = listOfNotNull(node.path),
        )
        entry(project, group, isStored = !node.isAuto)
    }
    return ProjectSidebar(profile, stored + discovered, archivedProjects)
}

/**
 * Why [summary] needs you, if it does: a request waits, a turn runs, or a reply was not read. Waiting
 * and running need live state; a cached row can still report an unread reply.
 */
private fun needOf(source: ChatListSource, summary: SessionSummary, attention: Map<SessionRef, ChatAttention>): NeedsYou? {
    val trustsList = source.connected && source.recent?.stale == false
    val open = attention[SessionRef(source.gatewayId, summary.sessionId)]
    return when {
        source.connected && open?.waiting == true -> NeedsYou.Waiting
        source.connected && (open?.running ?: (trustsList && summary.running)) -> NeedsYou.Running
        open?.unread ?: summary.unread -> NeedsYou.Unread
        else -> null
    }
}

/** A chat the gateway lists, once, with the tab it belongs to. */
private class Candidate(
    val profile: String,
    val summary: SessionSummary,
    val platform: String?,
    val label: String?,
    val messaging: MessagingRow?,
)

private class Shown(
    val source: ChatListSource,
    val profiles: List<ProfileSidebarSection>,
    val candidates: List<Candidate>,
) {
    fun needsYou(attention: Map<SessionRef, ChatAttention>): List<NeedsYouRow> {
        return candidates.mapNotNull { candidate ->
            val reason = needOf(source, candidate.summary, attention) ?: return@mapNotNull null
            NeedsYouRow(candidate.profile, candidate.summary, reason, candidate.platform, candidate.messaging)
        }.sortedWith(
            compareBy<NeedsYouRow> { it.reason.ordinal }
                .thenByDescending { it.summary.updatedAt ?: it.summary.startedAt ?: 0uL }
                .thenBy { it.summary.sessionId },
        )
    }

    /** Messaging chats without [hidden], newest first. */
    fun platformRows(hidden: Set<String>): List<PlatformRows> {
        val rows = linkedMapOf<String, MutableList<MessagingRow>>()
        val pinnedRows = hashMapOf<String, MutableList<MessagingRow>>()
        val conversations = hashMapOf<String, MutableList<PlatformConversation>>()
        val names = hashMapOf<String, String>()
        for (section in profiles) {
            for (messaging in section.messaging) {
                if (messaging.rows.isEmpty()) continue
                names.putIfAbsent(messaging.source, messaging.label)
                messaging.rows.filterTo(rows.getOrPut(messaging.source) { mutableListOf() }) { it.session.sessionId !in hidden }
                messaging.conversations.mapNotNullTo(conversations.getOrPut(messaging.source) { mutableListOf() }) { group ->
                    group.without(hidden)?.let { PlatformConversation(section.profile.name, it) }
                }
            }
        }
        for (candidate in candidates) {
            val platform = candidate.platform ?: continue
            if (candidate.messaging != null) continue
            val platformRows = rows.getOrPut(platform) { mutableListOf() }
            names.putIfAbsent(platform, candidate.label ?: platform)
            if (candidate.summary.sessionId !in hidden) {
                val row = MessagingRow(candidate.profile, candidate.summary)
                platformRows += row
                pinnedRows.getOrPut(platform) { mutableListOf() } += row
            }
        }
        val newest = compareByDescending<MessagingRow> { it.session.updatedAt ?: it.session.startedAt ?: 0uL }
        return rows.map { (source, list) ->
            PlatformRows(
                source,
                names[source] ?: source,
                list.sortedWith(newest),
                pinned = pinnedRows[source].orEmpty().sortedWith(newest),
                conversations = conversations[source].orEmpty(),
            )
        }
    }
}

/**
 * Every chat in [profiles] once: pinned, recent and scheduled runs (the app's), then each platform's
 * own rows and its pinned ones (core leaves pinned messaging rows out of its sections). A cron run
 * a platform's chat lists is the app's: it stays in Scheduled.
 */
private fun candidates(source: ChatListSource, profiles: List<ProfileSidebarSection>): List<Candidate> {
    val seen = HashSet<String>()
    val out = mutableListOf<Candidate>()
    fun add(profile: String, summary: SessionSummary, platform: String? = null, label: String? = null, row: MessagingRow? = null) {
        if (seen.add(summary.sessionId)) out += Candidate(profile, summary, platform, label, row)
    }
    val raw = source.recent?.rawGroups.orEmpty().associateBy { it.profile.name }
    for (section in profiles) {
        val name = section.profile.name
        section.pinnedSessions.forEach { add(name, it) }
        section.sessions.forEach { add(name, it) }
        section.cron.forEach { job -> job.runs.forEach { add(name, it.session) } }
        for (platform in section.messaging) {
            platform.rows.filter { it.cronJob == null }.forEach { add(name, it.session, platform.source, platform.label, it) }
        }
        for (pinned in raw[name]?.messaging.orEmpty()) {
            if (!pinned.pinned) continue
            val id = pinned.source?.trim()?.lowercase()?.takeIf { it.isNotEmpty() && isMessagingSource(it) } ?: continue
            val label = section.messaging.firstOrNull { it.source == id }?.label ?: sessionSourceLabel(id) ?: id
            add(name, pinned, id, label)
        }
    }
    return out
}
