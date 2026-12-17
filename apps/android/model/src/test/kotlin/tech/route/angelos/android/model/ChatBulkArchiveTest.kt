package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionSummary
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * The Chats list's multi-select: Select chats, tick, Archive (never Delete). Every tick is a full
 * [SessionTarget] (gateway, profile, session), taken when the row was ticked; Archive sends exactly
 * those through the one-chat archive path, once each, and says truthfully how it went. A chat the
 * gateway refused stays ticked to retry; the chats nobody ticked are never written to.
 */
class ChatBulkArchiveTest {
    @get:Rule
    val directory = TemporaryFolder()

    // MARK: - Selecting

    @Test
    fun selectingStartsEmptyAndTicksChatsByGatewayProfileAndSession() = withModel { _, model ->
        val chat = model.chat
        assertNull("not selecting until asked", chat.chatSelection.value)
        chat.toggleChatSelection(target(model, "g1", "a", "Alpha"))
        assertNull("a tick outside selection mode starts nothing", chat.chatSelection.value)

        chat.startChatSelection()
        assertEquals(ChatSelection(), chat.chatSelection.value)

        val alpha = target(model, "g1", "a", "Alpha")
        chat.toggleChatSelection(alpha)
        chat.toggleChatSelection(target(model, "g2", "a", "Alpha on Office"))
        chat.toggleChatSelection(target(model, "g1", "a", "Alpha in work", profile = "work"))
        assertEquals(
            "the same session id on another gateway or profile is another chat",
            listOf(Triple("g1", "default", "a"), Triple("g2", "default", "a"), Triple("g1", "work", "a")),
            chat.chatSelection.value!!.chats.map { Triple(it.ref.gatewayId, it.profile, it.ref.sessionId) },
        )

        chat.toggleChatSelection(alpha)
        assertEquals(2, chat.chatSelection.value!!.count)
        assertFalse(chat.chatSelection.value!!.has(alpha))
    }

    @Test
    fun cancelLeavesSelectionModeWritesNothingAndLeavesTheListAlone() = withModel { gateway, model ->
        val chat = model.chat
        chat.startChatSelection()
        chat.toggleChatSelection(target(model, "g1", "a", "Alpha"))
        assertEquals("selecting, one chat ticked", 1, requireNotNull(chat.chatSelection.value).count)
        chat.cancelChatSelection()
        assertNull(chat.chatSelection.value)
        assertTrue(gateway.calls.isEmpty())
        assertEquals(setOf("a", "b", "c"), model.chat.recent.value.getValue("g1").rows.map { it.sessionId }.toSet())
    }

    @Test
    fun theSelectionStaysWithinTheRowsStillListed() = withModel { _, model ->
        val chat = model.chat
        val alpha = target(model, "g1", "a", "Alpha")
        val beta = target(model, "g1", "b", "Beta")
        chat.startChatSelection()
        chat.toggleChatSelection(alpha)
        chat.toggleChatSelection(beta)

        // A refresh, a tab or another gateway's list leaves only some of them on screen.
        chat.pruneChatSelection(listOf(beta, target(model, "g1", "c", "Gamma")))
        assertEquals(listOf("b"), chat.chatSelection.value!!.chats.map { it.ref.sessionId })

        chat.pruneChatSelection(emptyList())
        assertEquals("still selecting, with nothing ticked", ChatSelection(), chat.chatSelection.value)
    }

    @Test
    fun onlyTheChatsTheChatsTabListsOnConnectedGatewaysCanBeTicked() = withModel { _, model ->
        val chat = model.chat
        fun view(tab: ChatListTab) = chatListView(
            listOf("g1", "g2").map { ChatListSource(it, chat.recent.value[it], true, null) }, emptyMap(), tab,
        )
        fun keys(targets: List<SessionTarget>) = targets.map { Triple(it.ref.gatewayId, it.profile, it.ref.sessionId) }

        assertEquals(
            listOf(Triple("g1", "default", "a"), Triple("g1", "default", "b"), Triple("g1", "default", "c")),
            keys(chat.selectableChats(view(ChatListTab.Chats), listOf("g1")).sortedBy { it.ref.sessionId }),
        )
        assertEquals(
            "a gateway that is not listed or not connected offers nothing",
            listOf(Triple("g2", "default", "a")),
            keys(chat.selectableChats(view(ChatListTab.Chats), listOf("g2"))),
        )
        assertTrue(chat.selectableChats(view(ChatListTab.Chats), emptyList()).isEmpty())
        assertTrue("other tabs list other things", chat.selectableChats(view(ChatListTab.Projects), listOf("g1", "g2")).isEmpty())
        assertTrue(chat.selectableChats(view(ChatListTab.Telegram), listOf("g1", "g2")).isEmpty())
    }

    // MARK: - Archive

    @Test
    fun archivingTwoChatsWritesEachOnceThroughTheSingleArchivePathAndLeavesTheThirdAlone() = withModel { gateway, model ->
        val chat = model.chat
        chat.startChatSelection()
        chat.toggleChatSelection(target(model, "g1", "a", "Alpha"))
        chat.toggleChatSelection(target(model, "g1", "b", "Beta"))

        val outcome = chat.archiveSelectedChats()

        assertEquals(listOf("archive g1/default/a=true", "archive g1/default/b=true"), gateway.calls)
        assertEquals(listOf("a", "b"), outcome.archived.map { it.ref.sessionId })
        assertTrue(outcome.failed.isEmpty())
        assertNull("everything went through: selection mode ends", chat.chatSelection.value)
        assertEquals("the third chat is still listed", listOf("c"), listed(model, "g1"))
        assertEquals("Archived 2 chats.", chat.lastNotice.value)
        assertNull(chat.lastError.value)
        assertTrue("nothing is left marked busy", chat.busySessions.value.isEmpty())
        assertEquals("the other gateway's list is untouched", listOf("a"), listed(model, "g2"))
        // The list the screen draws is derived from those groups a moment later.
        eventually { chat.recent.value.getValue("g1").rows.map { it.sessionId } == listOf("c") }
    }

    @Test
    fun oneChatKeepsTheSingleChatWording() = withModel { gateway, model ->
        val chat = model.chat
        chat.startChatSelection()
        chat.toggleChatSelection(target(model, "g1", "c", "Gamma"))
        chat.archiveSelectedChats()
        assertEquals(listOf("archive g1/default/c=true"), gateway.calls)
        assertEquals("Archived “Gamma”.", chat.lastNotice.value)
    }

    @Test
    fun tickedChatsOnTwoGatewaysAreEachWrittenToTheirOwnGatewayEvenWithTheSameSessionId() = withModel { gateway, model ->
        val chat = model.chat
        chat.startChatSelection()
        chat.toggleChatSelection(target(model, "g1", "a", "Alpha"))
        chat.toggleChatSelection(target(model, "g2", "a", "Alpha on Office"))

        chat.archiveSelectedChats()

        assertEquals(listOf("archive g1/default/a=true", "archive g2/default/a=true"), gateway.calls)
        assertEquals(listOf("b", "c"), listed(model, "g1"))
        assertTrue(listed(model, "g2").isEmpty())
    }

    @Test
    fun aFailedChatStaysTickedWithItsReasonAndTheReportIsTruthful() = withModel { gateway, model ->
        val chat = model.chat
        gateway.failures["g1/default/b"] = HermesException.Unavailable("sessions.archive is not served")
        chat.startChatSelection()
        chat.toggleChatSelection(target(model, "g1", "a", "Alpha"))
        chat.toggleChatSelection(target(model, "g1", "b", "Beta"))

        val outcome = chat.archiveSelectedChats()

        assertEquals(listOf("a"), outcome.archived.map { it.ref.sessionId })
        assertEquals(listOf("b" to "sessions.archive is not served"), outcome.failed.map { it.first.ref.sessionId to it.second })
        val selection = requireNotNull(chat.chatSelection.value)
        assertEquals("still selecting, the failed one still ticked", listOf("b"), selection.chats.map { it.ref.sessionId })
        assertFalse(selection.archiving)
        assertEquals(
            mapOf(SelectedChat("g1", "default", "b") to "sessions.archive is not served"),
            selection.failures,
        )
        val error = chat.lastError.value.orEmpty()
        assertTrue(error, error.startsWith("Archived 1 of 2 chats."))
        assertTrue(error, "“Beta”" in error && "sessions.archive is not served" in error)
        assertNull("a partial result is not announced as a success", chat.lastNotice.value)
        assertEquals("only the archived chat left the list", listOf("b", "c"), listed(model, "g1"))
        assertTrue(chat.busySessions.value.isEmpty())

        // Retry: only the chat that failed is sent again, and then the mode ends.
        gateway.failures.clear()
        chat.archiveSelectedChats()
        assertEquals(
            listOf("archive g1/default/a=true", "archive g1/default/b=true", "archive g1/default/b=true"),
            gateway.calls,
        )
        assertNull(chat.chatSelection.value)
        assertEquals("Archived “Beta”.", chat.lastNotice.value)
        assertEquals(listOf("c"), listed(model, "g1"))
    }

    @Test
    fun whenNothingWentThroughTheReportSaysSoAndEverythingStaysTicked() = withModel { gateway, model ->
        val chat = model.chat
        gateway.failures["g1/default/a"] = HermesException.Unavailable("offline")
        gateway.failures["g1/default/b"] = HermesException.Unavailable("offline")
        chat.startChatSelection()
        chat.toggleChatSelection(target(model, "g1", "a", "Alpha"))
        chat.toggleChatSelection(target(model, "g1", "b", "Beta"))

        val outcome = chat.archiveSelectedChats()

        assertTrue(outcome.archived.isEmpty())
        assertEquals(listOf("a", "b"), chat.chatSelection.value!!.chats.map { it.ref.sessionId })
        val error = chat.lastError.value.orEmpty()
        assertTrue(error, error.startsWith("Could not archive 2 chats"))
        assertTrue(error, "offline" in error)
        assertEquals("no row left the list", listOf("a", "b", "c"), listed(model, "g1"))
    }

    @Test
    fun anEmptySelectionWritesNothing() = withModel { gateway, model ->
        model.chat.startChatSelection()
        val outcome = model.chat.archiveSelectedChats()
        assertTrue(outcome.archived.isEmpty() && outcome.failed.isEmpty())
        assertTrue(gateway.calls.isEmpty())
        assertNotNull("still selecting", model.chat.chatSelection.value)
    }

    @Test
    fun whileOneBatchIsOnItsWayNothingIsSentTwiceAndNothingMovesTheTargets() = withModel { gateway, model ->
        val chat = model.chat
        chat.startChatSelection()
        chat.toggleChatSelection(target(model, "g1", "a", "Alpha"))
        chat.toggleChatSelection(target(model, "g1", "b", "Beta"))
        val release = CompletableDeferred<Unit>()
        gateway.gate = "g1/default/a" to release

        val running = chat.launchArchiveSelectedChats()
        eventually { gateway.calls.size == 1 }
        assertTrue("the batch is marked as submitting", chat.chatSelection.value!!.archiving)

        // Repeat taps, ticks, Back and a new Select chats change nothing while it submits...
        chat.launchArchiveSelectedChats().join()
        chat.toggleChatSelection(target(model, "g1", "c", "Gamma"))
        chat.cancelChatSelection()
        chat.startChatSelection()
        // ...and neither does a scope change: the batch was captured before the first write.
        model.selectGateway("g2")
        assertEquals(listOf("a", "b"), chat.chatSelection.value!!.chats.map { it.ref.sessionId })

        release.complete(Unit)
        running.join()
        assertEquals(listOf("archive g1/default/a=true", "archive g1/default/b=true"), gateway.calls)
        assertNull(chat.chatSelection.value)
        assertEquals(listOf("c"), listed(model, "g1"))
    }

    @Test
    fun aBatchIsFollowedByOneListRefreshPerGatewayNotOnePerChat() = withModel { gateway, model ->
        val chat = model.chat
        val g1Before = gateway.sidebarReads("g1")
        val g2Before = gateway.sidebarReads("g2")
        chat.startChatSelection()
        chat.toggleChatSelection(target(model, "g1", "a", "Alpha"))
        chat.toggleChatSelection(target(model, "g1", "b", "Beta"))
        chat.toggleChatSelection(target(model, "g1", "c", "Gamma"))
        chat.toggleChatSelection(target(model, "g2", "a", "Alpha on Office"))

        chat.archiveSelectedChats()

        // The refresh is debounced (400 ms): one read per gateway, however many chats went.
        eventually { gateway.sidebarReads("g1") == g1Before + 1 && gateway.sidebarReads("g2") == g2Before + 1 }
        delay(1_000)
        assertEquals(g1Before + 1, gateway.sidebarReads("g1"))
        assertEquals(g2Before + 1, gateway.sidebarReads("g2"))
    }

    // MARK: - Harness

    /**
     * The session ids a gateway's list holds, in order. Read from the raw groups the archive path
     * edits at once (as the one-chat archive test does); `rows` is derived from them a moment later.
     */
    private fun listed(model: AppModel, gatewayId: String): List<String> =
        model.chat.recent.value.getValue(gatewayId).rawGroups.flatMap { group -> group.sessions.map { it.sessionId } }

    private fun target(model: AppModel, gatewayId: String, sessionId: String, title: String, profile: String = "default") =
        model.chat.target(SessionRef(gatewayId, sessionId), profile, title)

    private suspend fun eventually(condition: () -> Boolean) {
        repeat(400) {
            if (condition()) return
            delay(5)
        }
        assertTrue("Condition was not met before timeout", condition())
    }

    /** Two gateways: Home lists Alpha, Beta and Gamma, Office lists an "a" of its own. */
    private fun withModel(block: suspend (ArchiveGateway, AppModel) -> Unit) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                manager.addGateway(remoteGateway("g1", "ws://127.0.0.1:1/api/ws"))
                manager.addGateway(remoteGateway("g2", "ws://127.0.0.1:2/api/ws"))
                val core = HermesClient(manager)
                val gateway = ArchiveGateway(
                    core,
                    mapOf(
                        "g1" to listOf(row("a", "Alpha"), row("b", "Beta"), row("c", "Gamma")),
                        "g2" to listOf(row("a", "Alpha on Office")),
                    ),
                )
                val model = AppModel(manager, gateway, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                try {
                    withTimeout(20_000) {
                        eventually {
                            model.chat.recent.value["g1"]?.rows?.size == 3 && model.chat.recent.value["g2"]?.rows?.size == 1
                        }
                        block(gateway, model)
                    }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }

    private fun row(id: String, title: String) = SessionSummary(id, "default", title, 4u, null, 1u, false, null, null, "gui")

    /** Lists what has not been archived; records each archive request as `archive gateway/profile/session=bool`. */
    private class ArchiveGateway(
        core: HermesClientInterface,
        private val rows: Map<String, List<SessionSummary>>,
    ) : HermesClientInterface by core {
        val calls = CopyOnWriteArrayList<String>()
        val failures = ConcurrentHashMap<String, Exception>()
        @Volatile var gate: Pair<String, CompletableDeferred<Unit>>? = null
        private val archived = ConcurrentHashMap.newKeySet<String>()
        private val reads = ConcurrentHashMap<String, AtomicInteger>()

        fun sidebarReads(gatewayId: String): Int = reads[gatewayId]?.get() ?: 0

        override fun setListener(listener: GatewayListener) = Unit

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) = Unit

        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> {
            reads.getOrPut(gatewayId) { AtomicInteger() }.incrementAndGet()
            val listed = rows[gatewayId].orEmpty().filterNot { "$gatewayId/${it.profile}/${it.sessionId}" in archived }
            return listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), listed, null))
        }

        override suspend fun setSessionArchived(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            archived: Boolean,
        ): SessionEditOutcome {
            val key = "$gatewayId/${profile ?: "-"}/$sessionId"
            calls += "archive $key=$archived"
            gate?.takeIf { it.first == key }?.second?.await()
            failures[key]?.let { throw it }
            if (archived) this.archived += key else this.archived -= key
            return SessionEditOutcome(sessionId, 1, null, archived, emptyList(), false)
        }
    }
}
