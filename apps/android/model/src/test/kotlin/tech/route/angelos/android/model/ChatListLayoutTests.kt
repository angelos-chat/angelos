package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionSummary
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** The Chats list's remembered layout: its format, and through the app model across restarts. */
class ChatListLayoutTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val store = InMemoryChatCacheStore()
    private val projects = "gw-g1-prof-work-projects"
    private val secretProject = "gw-g1-prof-work-projects-proj-Secret plan"

    @Test
    fun aLayoutRoundTripsForTheGatewaysItWasSavedFor() {
        val layout = ChatListLayout(
            tab = ChatListTab.Telegram,
            gateways = mapOf(
                "g1" to GatewayListLayout(setOf(projects, secretProject), ListAnchor("telegram", "gw-g1-prof-work-row-a", 42), ChatListTab.Projects),
                "g2" to GatewayListLayout(setOf("gw-g2-prof-default-scheduled"), tab = ChatListTab.Projects),
            ),
        )
        val scopes = mapOf("g1" to "scope-1", "g2" to "scope-2")
        val bytes = ChatCacheCodec.encodeLayout(layout, scopes::get, savedAtMs = 7)
        assertEquals(layout, ChatCacheCodec.decodeLayout(bytes, scopes::get))
        // g2 now leads elsewhere and g3 was never saved: only g1 comes back.
        assertEquals(
            layout.withoutGateway("g2"),
            ChatCacheCodec.decodeLayout(bytes) { if (it == "g1") "scope-1" else "another-server" },
        )
        // A gateway with no scope (removed) is not written at all.
        val written = String(ChatCacheCodec.encodeLayout(layout, { scopes["g1"].takeIf { _ -> it == "g1" } }, 0), Charsets.UTF_8)
        assertFalse("gw-g2-prof-default-scheduled" in written)
        assertTrue(written.contains("\"v\":${ChatCacheCodec.LAYOUT_VERSION}"))
    }

    @Test
    fun oldSharedAndAnchorTabsMigrateToTheFixedTabs() {
        fun legacy(tab: String): ChatListLayout? {
            val gateway = mapOf(
                "gw" to "g1", "scope" to "same", "expanded" to listOf(secretProject),
                "anchor" to mapOf("tab" to tab, "key" to "row", "offset" to 7),
            )
            val json = SettingsJson.write(mapOf("v" to 1L, "kind" to "layout", "tab" to tab, "gateways" to listOf(gateway)))
            return ChatCacheCodec.decodeLayout(json.toByteArray()) { "same" }
        }
        for ((old, expected) in listOf(
            ALL_CHATS_TAB to ChatListTab.Chats,
            "telegram" to ChatListTab.Telegram,
            "discord" to ChatListTab.Telegram,
            "whatsapp" to ChatListTab.Telegram,
        )) {
            val layout = checkNotNull(legacy(old))
            assertEquals(expected, layout.tabFor("g1"))
            assertEquals(expected.id, layout.gateways["g1"]?.anchor?.tab)
            assertEquals(setOf(secretProject), layout.expanded("g1"))
            val updated = layout.selected("g1", ChatListTab.Telegram).selected("g2", ChatListTab.Projects)
            assertEquals(ChatListTab.Telegram, updated.tabFor("g1"))
            assertEquals(ChatListTab.Projects, updated.tabFor("g2"))
            assertEquals(expected, updated.tabFor("g3"))
        }
        val staleBots = checkNotNull(legacy("bots"))
        assertEquals(ChatListTab.Chats, staleBots.tabFor("g1"))
        assertEquals(ChatListTab.Chats.id, staleBots.gateways["g1"]?.anchor?.tab)
    }

    @Test
    fun anotherVersionKindOrJunkReadsAsTheDefaults() {
        val scopes = mapOf("g1" to "scope-1")
        fun json(vararg pairs: Pair<String, Any?>) = SettingsJson.write(mapOf(*pairs)).toByteArray(Charsets.UTF_8)
        val gateway = mapOf("gw" to "g1", "scope" to "scope-1", "expanded" to listOf(projects))
        assertNull(ChatCacheCodec.decodeLayout(json("v" to 2L, "kind" to "layout", "tab" to "telegram", "gateways" to listOf(gateway)), scopes::get))
        assertNull(ChatCacheCodec.decodeLayout(json("v" to 1L, "kind" to "list", "tab" to "telegram"), scopes::get))
        assertNull(ChatCacheCodec.decodeLayout("{\"v\":1,".toByteArray(), scopes::get))
        assertNull(ChatCacheCodec.decodeLayout(json("v" to 1L, "kind" to "layout", "gateways" to listOf(mapOf("gw" to "g1"))), scopes::get))
        // A blank tab is the default one.
        assertEquals(
            ChatListLayout(gateways = mapOf("g1" to GatewayListLayout(setOf(projects)))),
            ChatCacheCodec.decodeLayout(json("v" to 1L, "kind" to "layout", "tab" to " ", "gateways" to listOf(gateway)), scopes::get),
        )
    }

    @Test
    fun togglingKeepsTheNewestSectionsAndForgettingAGatewayDropsIt() {
        var layout = ChatListLayout()
        repeat(ChatListLayout.MAX_SECTIONS + 5) { layout = layout.toggled("g1", "section-$it") }
        val open = layout.expanded("g1")
        assertEquals(ChatListLayout.MAX_SECTIONS, open.size)
        assertFalse("section-0" in open)
        assertTrue("section-${ChatListLayout.MAX_SECTIONS + 4}" in open)
        assertFalse("section-10" in layout.toggled("g1", "section-10").expanded("g1"))
        assertTrue(layout.withoutGateway("g1").gateways.isEmpty())
        assertEquals(layout, layout.anchored("g1", null))
    }

    @Test
    fun theLayoutIsSealedAfterTheDelayFlushedOnBackgroundAndRestoredWithTheCachedList() {
        val anchor = ListAnchor(ChatListTab.Chats.id, "gw-g1-prof-work-row-b", 12)
        appProcess(writeDelayMs = 60_000) { model ->
            warmUp(model)
            model.onBackground()
            eventually { ChatCache.listSlot("g1") in store.slots }
            model.chat.selectListTab(ChatListTab.Telegram).join()
            model.chat.toggleListSection("g1", projects).join()
            model.chat.toggleListSection("g1", secretProject).join()
            model.chat.setListAnchor("g1", anchor).join()
            assertEquals(setOf(projects, secretProject), model.chat.listLayout.value.expanded("g1"))
            // The burst window: nothing written yet.
            delay(50)
            assertNull(store.slots[ChatCache.LAYOUT_SLOT])
            model.onBackground()
            eventually { ChatCache.LAYOUT_SLOT in store.slots }
            val index = store.slots[ChatCache.INDEX_SLOT]?.let(ChatCacheCodec::decodeIndex)
            assertEquals("the index accounts for the slot", store.slots.getValue(ChatCache.LAYOUT_SLOT).size.toLong(), index?.layout)
            assertNull("nothing else was waiting", model.chat.flushChatCache())
        }
        appProcess(configure = { sidebarGate = CompletableDeferred() }) { model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 3 }
            // Here before the cached rows were: the list draws once, already in its place.
            assertNull(model.chat.selected.value)
            val layout = model.chat.listLayout.value
            assertEquals(ChatListTab.Telegram, layout.tabFor("g1"))
            assertEquals(ChatListTab.Chats, layout.tabFor("g2"))
            assertEquals(setOf(projects, secretProject), layout.expanded("g1"))
            assertEquals(anchor, model.chat.restoredListAnchors.value["g1"])
            model.chat.listAnchorRestored("g1").join()
            assertTrue("restored once", model.chat.restoredListAnchors.value.isEmpty())
            assertEquals(anchor, model.chat.listLayout.value.gateways["g1"]?.anchor)
        }
    }

    @Test
    fun theAllGatewaysChoiceIsKeptOnTheDeviceAndSurvivesARestart() {
        appProcess(writeDelayMs = 0) { model ->
            warmUp(model)
            assertFalse(model.chat.listLayout.value.showAllGateways)
            model.chat.setShowAllGateways(true).join()
            assertTrue(model.chat.showAllGateways)
            eventually { store.slots[ChatCache.LAYOUT_SLOT]?.let { "all_gateways" in String(it, Charsets.UTF_8) } == true }
        }
        appProcess(configure = { sidebarGate = CompletableDeferred() }) { model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 3 }
            assertTrue("restored before the list draws", model.chat.listLayout.value.showAllGateways)
            // Choosing a gateway scopes the list again, and that is kept too.
            model.selectGateway("g1")
            eventually { !model.chat.showAllGateways }
            eventually { store.slots[ChatCache.LAYOUT_SLOT]?.let { "all_gateways" !in String(it, Charsets.UTF_8) } == true }
        }
    }

    @Test
    fun clearingTheCacheEditingAndRemovingTheGatewayDropTheLayout() {
        appProcess { model ->
            warmUp(model)
            model.chat.toggleListSection("g1", secretProject).join()
            eventually { ChatCache.LAYOUT_SLOT in store.slots }
            model.clearChatCache()
            assertTrue(store.slots.isEmpty())
            // What the screen shows stays; only a later change writes again.
            assertEquals(setOf(secretProject), model.chat.listLayout.value.expanded("g1"))
        }
        appProcess { model ->
            warmUp(model)
            assertEquals("nothing was restored", ChatListLayout(), model.chat.listLayout.value)
            model.chat.selectListTab(ChatListTab.Telegram).join()
            model.chat.toggleListSection("g1", secretProject).join()
            eventually { store.slots[ChatCache.LAYOUT_SLOT]?.let { secretProject in String(it, Charsets.UTF_8) } == true }

            // Pointed at another server: its sections are not this one's.
            val before = model.gateways.value.single()
            model.updateGateway(before.copy(endpoint = "ws://127.0.0.1:2/api/ws", authToken = null))
            eventually { store.slots[ChatCache.LAYOUT_SLOT]?.let { secretProject in String(it, Charsets.UTF_8) } == false }
            assertTrue(model.chat.listLayout.value.expanded("g1").isEmpty())

            model.chat.toggleListSection("g1", secretProject).join()
            eventually { store.slots[ChatCache.LAYOUT_SLOT]?.let { secretProject in String(it, Charsets.UTF_8) } == true }
            model.removeGateway("g1")
            eventually { store.slots[ChatCache.LAYOUT_SLOT]?.let { "g1" in String(it, Charsets.UTF_8) } != true }
            assertTrue(model.chat.listLayout.value.gateways.isEmpty())
            assertEquals(ChatListTab.Chats, model.chat.listLayout.value.tabFor("g1"))
        }
    }

    // MARK: - Harness

    private suspend fun warmUp(model: AppModel) {
        model.chat.recent.first { it["g1"]?.rows?.size == 3 && it["g1"]?.loading == false }
    }

    /** One app process over the shared registry and [store]: a second call is a cold start. */
    private fun appProcess(
        configure: LayoutGateway.() -> Unit = {},
        writeDelayMs: Long = 0,
        block: suspend (AppModel) -> Unit,
    ) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                if (manager.listGateways().none { it.id == "g1" }) manager.addGateway(remoteGateway("g1", ENDPOINT))
                val core = HermesClient(manager)
                val gateway = LayoutGateway(core).apply(configure)
                val model = AppModel(
                    manager, gateway, mainDispatcher = dispatcher, ioDispatcher = dispatcher,
                    chatCacheStore = store, chatCacheLimits = ChatCacheLimits(writeDelayMs = writeDelayMs),
                )
                try {
                    withTimeout(10_000) { block(model) }
                } finally {
                    gateway.sidebarGate?.complete(Unit)
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }

    private suspend fun eventually(condition: () -> Boolean) {
        repeat(600) {
            if (condition()) return
            delay(5)
        }
        assertTrue("Condition was not met before timeout", condition())
    }

    private class LayoutGateway(core: HermesClientInterface) : HermesClientInterface by core {
        @Volatile var sidebarGate: CompletableDeferred<Unit>? = null

        override fun setListener(listener: GatewayListener) = Unit

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) = Unit

        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = listOf(PROFILE)

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> {
            sidebarGate?.await()
            return listOf(ProfileSessions(PROFILE, listOf(row("a", 300u), row("b", 200u), row("c", 100u)), null))
        }

        private fun row(id: String, updated: ULong) =
            SessionSummary(id, "work", id.uppercase(), updated, 100u, 2u, false, null, null, "gui")
    }

    private companion object {
        const val ENDPOINT = "ws://127.0.0.1:1/api/ws"
        val PROFILE = ProfileSummary("work", null, true, null, null)
    }
}
