package tech.route.angelos.android.model

import tech.route.angelos.android.core.CronJobGroup
import tech.route.angelos.android.core.CronSessionRow
import tech.route.angelos.android.core.MessagingConversationGroup
import tech.route.angelos.android.core.MessagingGroupKind
import tech.route.angelos.android.core.MessagingTopic
import tech.route.angelos.android.core.MessagingRow
import tech.route.angelos.android.core.MessagingSection
import tech.route.angelos.android.core.ProjectGroup
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.ProjectNode
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionSummary
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** What needs you on the Chats screen and the messaging tabs, from the lists and the open chats' live state. */
class ChatListModelTests {
    @Test
    fun needsYouPutsWaitingThenRunningThenUnreadEachNewestFirst() {
        val list = recentOf(
            section(
                sessions = listOf(
                    row("quiet", 900u),
                    row("unread-old", 100u, unread = true),
                    row("unread-new", 500u, unread = true),
                    row("running", 200u, running = true),
                    row("running-new", 600u, running = true),
                    row("waiting", 50u),
                ),
            ),
        )
        val view = view(list, attention = mapOf(ref("waiting") to ChatAttention(running = true, waiting = true, unread = false)))
        val g1 = view.gateways.getValue("g1")
        assertEquals(
            listOf("waiting", "running-new", "running", "unread-new", "unread-old"),
            g1.needsYou.map { it.summary.sessionId },
        )
        assertEquals(
            listOf(NeedsYou.Waiting, NeedsYou.Running, NeedsYou.Running, NeedsYou.Unread, NeedsYou.Unread),
            g1.needsYou.map { it.reason },
        )
        // The rows stay where the list puts them: last activity first, not pulled out.
        assertEquals(
            listOf("quiet", "unread-old", "unread-new", "running", "running-new", "waiting"),
            g1.profiles.single().sessions.map { it.sessionId },
        )
    }

    @Test
    fun aChatThatNeedsYouStaysInItsOwnPlaceAndIsListedOnce() {
        val pinned = row("p", 800u, pinned = true, running = true)
        val a = row("a", 300u, unread = true)
        val b = row("b", 200u)
        val run = row("c", 700u, source = "cron", running = true)
        val before = recentOf(
            section(
                pinned = listOf(pinned),
                sessions = listOf(a, b),
                cron = listOf(CronJobGroup("job", "work", "Nightly", listOf(CronSessionRow("work", run)))),
            ),
        )
        val shown = view(before).gateways.getValue("g1")
        assertEquals(listOf("p", "c", "a"), shown.needsYou.map { it.summary.sessionId })
        val profile = shown.profiles.single()
        val everywhere = profile.pinnedSessions.map { it.sessionId } +
            profile.sessions.map { it.sessionId } + profile.cron.flatMap { job -> job.runs.map { it.session.sessionId } }
        assertEquals("each chat shows once", everywhere.distinct(), everywhere)
        assertEquals(listOf("p", "a", "b", "c"), everywhere)
        assertSame("the section is the list's own", before.profiles.single(), profile)

        // Read, finished: nothing needs you, and the rows have not moved.
        val after = recentOf(
            section(
                pinned = listOf(pinned.copy(running = false)),
                sessions = listOf(a.copy(unread = false), b),
                cron = listOf(CronJobGroup("job", "work", "Nightly", listOf(CronSessionRow("work", run.copy(running = false))))),
            ),
        )
        val back = view(after).gateways.getValue("g1")
        assertTrue(back.needsYou.isEmpty())
        assertSame("nothing to leave out keeps the section itself", after.profiles.single(), back.profiles.single())
        assertEquals(listOf("a", "b"), back.profiles.single().sessions.map { it.sessionId })
    }

    @Test
    fun anOpenChatsLiveStateDecidesOverItsListRow() {
        val list = recentOf(section(sessions = listOf(row("read-here", 300u, unread = true), row("busy", 200u, running = true))))
        val view = view(
            list,
            attention = mapOf(
                // Opened on this device since the list was read: read, and its turn has ended.
                ref("read-here") to ChatAttention(running = false, waiting = false, unread = false),
                ref("busy") to ChatAttention(running = false, waiting = false, unread = false),
            ),
        )
        assertTrue(view.gateways.getValue("g1").needsYou.isEmpty())
    }

    @Test
    fun aCachedListOrAnOfflineGatewayNeverShowsWaitingOrRunning() {
        val cached = recentOf(
            section(sessions = listOf(row("a", 300u, unread = true), row("b", 200u), row("c", 100u, running = true))),
            stale = true,
        )
        val waitingHere = mapOf(ref("b") to ChatAttention(running = true, waiting = true, unread = false))
        // Offline: only what the device knows for sure, that a reply was not read yet.
        val offline = view(cached, attention = waitingHere, connected = false).gateways.getValue("g1")
        assertEquals(listOf("a" to NeedsYou.Unread), offline.needsYou.map { it.summary.sessionId to it.reason })
        // Connected, still on the cached copy: the copy's "running" is not trusted; a live chat's own state is.
        val dialled = view(cached, attention = waitingHere, connected = true).gateways.getValue("g1")
        assertEquals(
            listOf("b" to NeedsYou.Waiting, "a" to NeedsYou.Unread),
            dialled.needsYou.map { it.summary.sessionId to it.reason },
        )
        // Without the live chat, nothing in the copy says waiting.
        val copyOnly = view(cached, connected = true).gateways.getValue("g1")
        assertTrue(copyOnly.needsYou.none { it.reason == NeedsYou.Waiting || it.reason == NeedsYou.Running })
    }

    @Test
    fun chatsAndTelegramShowOnlyTheirRowsAndTheirOwnNeedsYou() {
        val list = recentOf(
            section(
                sessions = listOf(row("app", 100u), row("app-unread", 90u, unread = true)),
                messaging = listOf(
                    row("t1", 500u, source = "telegram"),
                    row("t2", 300u, source = "telegram", unread = true),
                    row("d1", 400u, source = "discord"),
                    row("d2", 350u, source = "discord", running = true),
                ),
            ),
        )
        val chats = view(list)
        assertEquals(ChatListTab.Chats, chats.tab)
        assertEquals(1, chats.chatsAttentionCount)
        assertTrue(chats.messagingAttention)
        val g1 = chats.gateways.getValue("g1")
        assertEquals(listOf("app-unread"), g1.needsYou.map { it.summary.sessionId })
        assertEquals(listOf("app", "app-unread"), g1.profiles.single().sessions.map { it.sessionId })
        assertTrue(g1.profiles.single().messaging.isEmpty())
        assertTrue(g1.platforms.isEmpty())

        val telegram = view(list, tab = ChatListTab.Telegram).gateways.getValue("g1")
        assertEquals(listOf("d2", "t2"), telegram.needsYou.map { it.summary.sessionId })
        assertEquals(mapOf("telegram" to listOf("t1", "t2"), "discord" to listOf("d1", "d2")), telegram.platforms.associate {
            it.source to it.rows.map { row -> row.session.sessionId }
        })
        assertTrue(telegram.profiles.isEmpty())
        assertTrue(telegram.projects.isEmpty())
    }

    @Test
    fun projectsShowOnlyActualProjectsAndKeepCoresListedSessionsInChats() {
        val older = row("older", 100u, unread = true)
        val newer = row("newer", 300u)
        val other = row("other", 200u)
        val node = ProjectNode("p1", "Release", "/srv/release", null, null, false, false, 2u, null, listOf("older", "newer"))
        val stored = ProjectInfo(node.id, node.label, node.path, false, listOfNotNull(node.path))
        val archived = stored.copy(id = "p2", name = "Previous", archived = true)
        val section = section(sessions = listOf(newer, older, other))
        val profile = section.sidebar.copy(
            projects = listOf(stored),
            archivedProjects = listOf(archived),
            projectGroups = listOf(
                ProjectGroup(node.id, node.label, node, listOf(older, newer)),
                ProjectGroup("__none__", "Other Sessions", null, listOf(other)),
            ),
        )
        val list = RecentSessions(profiles = listOf(profile), rawGroups = listOf(section.raw))
        val chats = view(list).gateways.getValue("g1")
        assertEquals(listOf(newer, older, other), chats.profiles.single().sessions)
        assertEquals(listOf(older), chats.needsYou.map { it.summary })
        assertTrue(chats.profiles.single().projectGroups.isEmpty())
        assertTrue(chats.profiles.single().projects.isEmpty())
        assertTrue(chats.profiles.single().archivedProjects.isEmpty())
        assertTrue(chats.projects.isEmpty())

        val projects = view(list, tab = ChatListTab.Projects).gateways.getValue("g1")
        val pane = projects.projects.single()
        assertEquals(stored, pane.entries.single().project)
        assertEquals(listOf(newer, older), pane.entries.single().sessions)
        assertEquals(listOf(archived), pane.archivedProjects)
        assertTrue(projects.profiles.isEmpty())
        assertTrue(projects.platforms.isEmpty())
        // A project's chats are marked in their place too: the unread one in Release.
        assertEquals(listOf(older), projects.needsYou.map { it.summary })
    }

    @Test
    fun messagingErrorsStayInTelegramEvenWhenThePlatformListIsEmpty() {
        val section = section()
        val recent = RecentSessions(profiles = listOf(section.sidebar.copy(messagingError = "Unreadable")))
        assertTrue(view(recent).gateways.getValue("g1").messagingErrors.isEmpty())
        assertEquals(
            mapOf("work" to "Unreadable"),
            view(recent, tab = ChatListTab.Telegram).gateways.getValue("g1").messagingErrors,
        )
    }

    @Test
    fun aPlatformTabListsItsChatsNewestFirstWithPinnedOnesAndDeliveredRuns() {
        val delivered = MessagingRow("work", row("run", 450u, source = "cron"), "Nightly", "chat-1", null)
        val list = recentOf(
            section(
                sessions = listOf(row("app", 100u)),
                messaging = listOf(row("t1", 500u, source = "telegram"), row("t2", 300u, source = "Telegram ")),
                pinnedMessaging = listOf(row("tp", 400u, source = "telegram", pinned = true)),
                delivered = mapOf("telegram" to listOf(delivered)),
            ),
        )
        val tab = view(list, tab = ChatListTab.Telegram).gateways.getValue("g1").platforms.single()
        assertEquals(listOf("t1", "run", "tp", "t2"), tab.rows.map { it.session.sessionId })
        assertSame(delivered, tab.rows[1])
    }

    @Test
    fun platformHeadersOnlyHideForATelegramOnlyGateway() {
        val tg = row("t", 300u, source = "telegram")
        val discord = row("d", 100u, source = "discord")
        fun gateway(vararg rows: SessionSummary) = view(
            recentOf(section(messaging = rows.toList())), tab = ChatListTab.Telegram,
        ).gateways.getValue("g1")
        assertFalse(gateway(tg).showsPlatformHeader("telegram"))
        assertTrue(gateway(discord).showsPlatformHeader("discord"))
        assertTrue(gateway(tg, discord).showsPlatformHeader("telegram"))
        assertTrue(gateway(tg, discord.copy(unread = true)).showsPlatformHeader("telegram"))
    }

    @Test
    fun theMessagingDotFollowsShownGatewaysAndUsesUnreadOrWaitingEvenWhenRunning() {
        val own = row("own", 100u, unread = true)
        val busy = row("busy", 600u, source = "telegram", running = true)
        val foreign = row("foreign", 400u, source = "discord", profile = "home", unread = true)
        val g1 = recentOf(
            section(sessions = listOf(own), messaging = listOf(busy)),
            section(profile = "home", messaging = listOf(foreign.copy(unread = false))),
        )
        val sources = listOf(ChatListSource("g1", g1, connected = true, profileFilter = "work"))
        fun shown(attention: ChatAttention) = chatListView(
            sources, mapOf(ref("busy") to attention), ChatListTab.Chats,
        )
        assertFalse(shown(ChatAttention(running = true, waiting = false, unread = false)).messagingAttention)
        assertTrue(shown(ChatAttention(running = true, waiting = false, unread = true)).messagingAttention)
        assertTrue(shown(ChatAttention(running = true, waiting = true, unread = false)).messagingAttention)

        val second = ChatListSource("g2", recentOf(section(messaging = listOf(busy.copy(unread = true)))), false, null)
        val view = chatListView(sources + second, emptyMap(), ChatListTab.Telegram)
        assertTrue(view.messagingAttention)
        assertEquals(listOf("busy"), view.gateways.getValue("g2").needsYou.map { it.summary.sessionId })
        assertFalse(chatListView(sources, emptyMap(), ChatListTab.Telegram).gateways.getValue("g1").showsPlatformHeader("telegram"))
        val withUnread = recentOf(
            section(sessions = listOf(own), messaging = listOf(busy)),
            section(profile = "home", messaging = listOf(foreign)),
        )
        val filtered = chatListView(sources.map { it.copy(recent = withUnread) }, emptyMap(), ChatListTab.Telegram)
        assertTrue("a profile chip leaves the dot for the whole gateway", filtered.messagingAttention)
        assertFalse(filtered.gateways.getValue("g1").showsPlatformHeader("telegram"))
        val unfiltered = chatListView(sources.map { it.copy(recent = withUnread, profileFilter = null) }, emptyMap(), ChatListTab.Telegram)
        assertTrue(unfiltered.gateways.getValue("g1").showsPlatformHeader("telegram"))
    }

    @Test
    fun aPlatformTabKeepsCoresGroupsAndTopicsLikeMacOS() {
        val dm = row("dm", 600u, source = "telegram")
        val general = row("general", 500u, source = "telegram")
        val build = row("build", 400u, source = "telegram", unread = true)
        val family = row("family", 300u, source = "telegram")
        fun r(s: SessionSummary) = MessagingRow("work", s)
        val groups = listOf(
            MessagingConversationGroup("dm-1", "Bot DMs", MessagingGroupKind.DIRECT, listOf(r(dm)), emptyList()),
            MessagingConversationGroup(
                "forum-1", "Hermes HQ", MessagingGroupKind.FORUM_GROUP, listOf(r(general), r(build)),
                listOf(
                    MessagingTopic("1", "General", true, "forum-1", "work", listOf(r(general))),
                    MessagingTopic("7", "Builds", true, "forum-1", "work", listOf(r(build))),
                ),
            ),
            MessagingConversationGroup("grp-1", "Family", MessagingGroupKind.GROUP, listOf(r(family)), emptyList()),
        )
        val list = recentOf(
            section(
                sessions = listOf(row("app", 100u)),
                messaging = listOf(dm, general, build, family),
                pinnedMessaging = listOf(row("tp", 700u, source = "telegram", pinned = true)),
                conversations = mapOf("telegram" to groups),
            ),
        )
        val tab = view(list, tab = ChatListTab.Telegram).gateways.getValue("g1")
        assertEquals("the unread topic chat needs you", listOf("build"), tab.needsYou.map { it.summary.sessionId })
        val telegram = tab.platforms.single()
        assertTrue(telegram.grouped)
        assertEquals(listOf("tp"), telegram.pinned.map { it.session.sessionId })
        assertEquals(listOf("Bot DMs", "Hermes HQ", "Family"), telegram.conversations.map { it.group.title })
        val forum = telegram.conversations[1].group
        assertEquals("the topic keeps its chat", listOf("General", "Builds"), forum.topics.map { it.title })
        assertEquals(listOf("general", "build"), forum.rows.map { it.session.sessionId })
        assertEquals("work", telegram.conversations[0].profile)

        val onlyDms = recentOf(
            section(
                messaging = listOf(dm),
                conversations = mapOf("telegram" to groups.take(1)),
            ),
        )
        assertFalse("a lone DM group is not structure: flat rows, as macOS", view(onlyDms, tab = ChatListTab.Telegram).gateways.getValue("g1").platforms.single().grouped)
    }

    // MARK: - Fixtures

    private fun view(
        recent: RecentSessions,
        attention: Map<SessionRef, ChatAttention> = emptyMap(),
        connected: Boolean = true,
        tab: ChatListTab = ChatListTab.Chats,
    ) = chatListView(listOf(ChatListSource("g1", recent, connected, profileFilter = null)), attention, tab)

    private fun ref(id: String) = SessionRef("g1", id)

    private fun row(
        id: String,
        updated: ULong,
        source: String = "gui",
        unread: Boolean = false,
        running: Boolean = false,
        pinned: Boolean = false,
        profile: String = "work",
    ) = SessionSummary(
        sessionId = id, profile = profile, title = id.uppercase(), updatedAt = updated, startedAt = 1u, messageCount = 2u,
        running = running, preview = null, model = null, source = source, pinned = pinned, unread = unread,
    )

    private class Section(val sidebar: ProfileSidebarSection, val raw: ProfileSessions)

    /** One profile as [ChatController] groups it: messaging by platform (core's labels), newest first, pinned left out. */
    private fun section(
        profile: String = "work",
        pinned: List<SessionSummary> = emptyList(),
        sessions: List<SessionSummary> = emptyList(),
        messaging: List<SessionSummary> = emptyList(),
        pinnedMessaging: List<SessionSummary> = emptyList(),
        delivered: Map<String, List<MessagingRow>> = emptyMap(),
        cron: List<CronJobGroup> = emptyList(),
        conversations: Map<String, List<MessagingConversationGroup>> = emptyMap(),
    ): Section {
        val summary = ProfileSummary(profile, null, profile == "work", null, null)
        val labels = mapOf("telegram" to "Telegram", "discord" to "Discord")
        val bySource = messaging.groupBy { it.source!!.trim().lowercase() }
        val platforms = (bySource.keys + delivered.keys).distinct().map { source ->
            val rows = bySource[source].orEmpty().map { MessagingRow(profile, it) } + delivered[source].orEmpty()
            MessagingSection(source, labels.getValue(source), rows.sortedByDescending { it.session.updatedAt }, conversations[source].orEmpty())
        }
        return Section(
            ProfileSidebarSection(summary, pinnedSessions = pinned, sessions = sessions, messaging = platforms, cron = cron),
            ProfileSessions(summary, pinned + sessions + cron.flatMap { job -> job.runs.map { it.session } }, null, messaging + pinnedMessaging),
        )
    }

    private fun recentOf(vararg sections: Section, stale: Boolean = false) = RecentSessions(
        profiles = sections.map { it.sidebar },
        rawGroups = sections.map { it.raw },
        stale = stale,
    )
}
