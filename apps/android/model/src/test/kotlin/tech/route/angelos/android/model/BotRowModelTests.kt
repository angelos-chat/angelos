package tech.route.angelos.android.model

import tech.route.angelos.android.core.BotMeta
import tech.route.angelos.android.core.BotRingKind
import tech.route.angelos.android.core.BotRowStatus
import tech.route.angelos.android.core.BotSession
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.botMarkPalette
import tech.route.angelos.android.core.isStockDefaultBot
import tech.route.angelos.android.core.normalizedBotShape
import tech.route.angelos.android.core.shouldShowBotRow
import tech.route.angelos.android.core.visibleBotRowBots
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The bots row and bot marks on Android, through the shared core (`core/src/design`). */
class BotRowModelTests {
    private fun makeBot(
        gatewayId: String = "gw-1",
        name: String,
        pinned: Boolean = false,
        hidden: Boolean = false,
        custom: Boolean = false,
        color: String? = null,
        activityS: Double? = null,
        reachable: Boolean = true,
    ): RosterBot = RosterBot(
        gatewayId = gatewayId,
        gatewayName = "gw",
        profile = ProfileSummary(
            name = name,
            displayName = null,
            isDefault = name == "default",
            model = null,
            provider = null,
            description = null,
            path = null,
            hasAvatar = false,
            previousNames = emptyList(),
            canonicalSession = activityS?.let { ts ->
                BotSession(
                    id = "sess-$name",
                    resolvedId = null,
                    title = null,
                    rootTitle = null,
                    preview = null,
                    lastActive = ts,
                    messageCount = null,
                    liveMessageCount = null,
                )
            },
            lastSession = null,
            botMeta = BotMeta(
                pinned = pinned,
                hidden = hidden,
                custom = custom,
                color = color,
            ),
            uiMetaJson = null,
            botMetaRevision = null,
        ),
        hermesHandleTaken = false,
        reachable = reachable,
    )

    @Test
    fun staleBotsTabFallsBackToChatsAndIsAbsentFromTabList() {
        assertEquals(ChatListTab.Chats, ChatListTab.fromSaved("bots"))
        assertEquals(ChatListTab.Chats, shownChatListTab(ChatListTab.Bots, kanban = false))
        assertEquals(ChatListTab.Chats, shownChatListTab(ChatListTab.Bots, kanban = true))
        assertFalse(ChatListTab.Bots in chatListTabs(kanban = false))
        assertFalse(ChatListTab.Bots in chatListTabs(kanban = true))
        assertEquals(listOf(ChatListTab.Chats, ChatListTab.Projects, ChatListTab.Telegram), chatListTabs(kanban = false))
        assertEquals(listOf(ChatListTab.Chats, ChatListTab.Projects, ChatListTab.Telegram, ChatListTab.Kanban), chatListTabs(kanban = true))
    }

    @Test
    fun rowVisibilityRespectsCustomAndDefaultRules() {
        val stockDefault = makeBot(name = "default", activityS = 100.0)
        assertFalse(shouldShowBotRow(emptyList()))
        assertFalse(shouldShowBotRow(listOf(stockDefault)))

        val customDefault = makeBot(name = "default", custom = true, activityS = 100.0)
        assertTrue(shouldShowBotRow(listOf(customDefault)))

        val atlas = makeBot(name = "Atlas", activityS = 200.0)
        assertTrue(shouldShowBotRow(listOf(stockDefault, atlas)))
    }

    @Test
    fun hiddenFilteredAndActiveStatesNeverReorder() {
        val bots = listOf(
            makeBot(name = "default", activityS = 100.0),
            makeBot(name = "Atlas", pinned = true, activityS = 50.0),
            makeBot(name = "HiddenBot", pinned = true, hidden = true, activityS = 999.0),
            makeBot(name = "Musa", activityS = 300.0),
        )
        val items = buildBotRowItems(visibleBotRowBots(bots, listOf("gw-1"))) { bot ->
            if (bot.name == "default") BotRowStatus(working = true, unread = true) else BotRowStatus()
        }
        assertEquals(listOf("Atlas", "Musa", "default"), items.map { it.profileName })
        assertEquals(listOf("gw-1::Atlas", "gw-1::Musa", "gw-1::default"), items.map { it.id })
        assertEquals(listOf(false, false, true), items.map { it.isStockDefault })
    }

    /** Only the listed gateways' bots, in one order across them. */
    @Test
    fun rowIsScopedToTheListedGateways() {
        val roster = listOf(
            makeBot("g1", "default", activityS = 100.0),
            makeBot("g1", "atlas", pinned = true, activityS = 300.0),
            makeBot("g2", "default", activityS = 50.0),
            makeBot("g2", "musa", activityS = 200.0),
        )
        assertEquals(listOf("g1::atlas", "g1::default"), visibleBotRowBots(roster, listOf("g1")).map { it.id })
        assertEquals(listOf("g2::musa", "g2::default"), visibleBotRowBots(roster, listOf("g2")).map { it.id })
        assertEquals(
            listOf("g1::atlas", "g2::musa", "g1::default", "g2::default"),
            visibleBotRowBots(roster, listOf("g1", "g2")).map { it.id },
        )
    }

    /**
     * The old Bots pane's filter, now the row's too: a bot a disconnected gateway still lists gives
     * way to a reachable bot of the same name; its other bots stay.
     */
    @Test
    fun rowPrefersReachableBotsOverUnreachableTwins() {
        val roster = listOf(
            makeBot("lan", "default", activityS = 900.0, reachable = false),
            makeBot("lan", "atlas", activityS = 800.0, reachable = false),
            makeBot("lan", "solo", activityS = 700.0, reachable = false),
            makeBot("p2p", "default", activityS = 100.0),
            makeBot("p2p", "atlas", activityS = 50.0),
        )
        assertEquals(
            listOf("lan::solo", "p2p::default", "p2p::atlas"),
            visibleBotRowBots(roster, listOf("lan", "p2p")).map { it.id },
        )
        assertEquals(listOf("lan::solo"), visibleBotRowBots(roster, listOf("lan")).map { it.id })
    }

    @Test
    fun statusCombinationsPreserveRingPrecedenceAndNonColorSignals() {
        val idle = BotRowStatus()
        assertEquals(BotRingKind.NONE, idle.ringKind)
        assertFalse(idle.isHot)

        val openOnly = BotRowStatus(open = true)
        assertEquals(BotRingKind.NONE, openOnly.ringKind)
        assertFalse(openOnly.isHot)

        val waiting = BotRowStatus(needsYou = true)
        assertEquals(BotRingKind.NONE, waiting.ringKind)
        assertTrue(waiting.isHot)

        val unread = BotRowStatus(unread = true)
        assertEquals(BotRingKind.NONE, unread.ringKind)
        assertTrue(unread.isHot)

        val combined = BotRowStatus(open = true, working = true, unread = true, needsYou = true)
        assertEquals(BotRingKind.NONE, combined.ringKind)
        assertTrue(combined.needsYou)
        assertTrue(combined.unread)
        assertTrue(combined.isHot)
    }

    @Test
    fun markColorsAndFallbacksMatchSpec() {
        val stock = makeBot(name = "default")
        val stockColors = botMarkPalette(BotRules.appearance(stock), isStockDefaultBot(stock))
        assertTrue(stockColors.themed)
        assertEquals("circle", stockColors.shape)
        assertEquals(0, stockColors.gaze.toInt())
        for (unknown in listOf("sigil-3", "blobatar:abc")) {
            assertEquals("circle", normalizedBotShape(unknown))
        }
        assertEquals("cloud", normalizedBotShape("cloud"))
        for ((hex, eye) in listOf("#cccccc" to 0x141416u, "#efe9dc" to 0x141416u)) {
            val bot = makeBot(name = "Atlas", color = hex)
            assertEquals(eye, botMarkPalette(BotRules.appearance(bot), false).eye)
        }
    }

    @Test
    fun faceNameVectors() {
        data class Vector(val name: String, val shape: String, val gaze: Int, val body: UInt)
        for ((name, shape, gaze, body) in listOf(
            Vector("Angelos", "hexagon", 2, 0xc5e84au),
            Vector("Atlas", "capsule", 3, 0x3b82f6u),
            Vector("Musa", "cloud", 2, 0x66d1ffu),
            Vector("Ledger", "pebble", 3, 0x3b82f6u),
            Vector("Nimbus SEO", "capsule", 5, 0x4de0c0u),
            Vector("Lumi", "hexagon", 0, 0xff8fb1u),
            Vector("Reviewer", "hexagon", 4, 0x4de0c0u),
            Vector("default", "circle", 0, 0xc5e84au),
            Vector("", "circle", 0, 0x66d1ffu),
            Vector("é", "pebble", 5, 0x4de0c0u),
            Vector("🐴", "hexagon", 1, 0xc5e84au),
            Vector("research", "capsule", 5, 0x3b82f6u),
            Vector("writer", "capsule", 0, 0xc5e84au),
            Vector("coder", "hexagon", 2, 0xff5f6du),
        )) {
            val bot = makeBot(name = name, custom = true)
            val palette = botMarkPalette(BotRules.appearance(bot), isStockDefaultBot(bot))
            assertEquals(name == "default", palette.themed)
            assertEquals(name, shape, palette.shape)
            assertEquals(name, gaze, palette.gaze.toInt())
            assertEquals(name, body, palette.body)
        }
    }

    @Test
    fun botRowStatusCombinesStateAndCanonicalAttention() {
        val atlas = makeBot(name = "Atlas", activityS = 200.0)
        val ref = SessionRef("gw-1", "sess-Atlas")
        val status = botRowStatusFor(
            bot = atlas,
            botsState = BotsState(busy = setOf(atlas.id), unread = setOf(atlas.id)),
            selectedBotId = atlas.id,
            openSessionRef = null,
            attention = mapOf(ref to ChatAttention(running = false, waiting = true, unread = false)),
        )
        assertTrue(status.working)
        assertTrue(status.unread)
        assertTrue(status.needsYou)
        assertTrue(status.open)
        assertEquals(BotRingKind.NONE, status.ringKind)
    }
}
