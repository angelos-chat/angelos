package tech.route.angelos.android.model

import tech.route.angelos.android.core.ApprovalPrompt
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubmitReceipt
import tech.route.angelos.android.core.TranscriptMessage
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** The chat cache through the app model: cache first on a cold start, then live, in place. */
class ChatCacheModelTest {
    @get:Rule
    val directory = TemporaryFolder()

    private val store = InMemoryChatCacheStore()
    private val ref = SessionRef("g1", "a")

    @Test
    fun aColdStartShowsTheCachedListThenReconcilesTheLiveOneInPlace() {
        appProcess {_, model -> warmUp(model) }
        appProcess({sidebarGate = CompletableDeferred() }) { gateway, model ->
            val cached = model.chat.recent.first { it["g1"]?.rows?.size == 3 }.getValue("g1")
            assertTrue("the copy is marked stale", cached.stale)
            assertEquals(listOf("Plan", "Notes", "Old idea"), cached.rows.map { it.title })
            eventually { gateway.calls("sidebar").isNotEmpty() }
            assertTrue("the live read shows as updating", model.chat.recent.value.getValue("g1").loading)
            val unchanged = cached.rows.single { it.sessionId == "b" }

            // Elsewhere, a chat was renamed, one deleted and one started.
            gateway.sidebarRows = listOf(
                group(row("d", "Fresh", updated = 400u), row("a", "Plan, renamed", updated = 300u), row("b", "Notes", updated = 200u)),
            )
            gateway.sidebarGate!!.complete(Unit)
            val live = model.chat.recent.first {
                it["g1"]?.let { recent -> !recent.stale && !recent.loading && recent.rows.any { row -> row.sessionId == "d" } } == true
            }.getValue("g1")
            assertEquals(listOf("d", "a", "b"), live.rows.map { it.sessionId })
            assertSame("an unchanged row keeps its object", unchanged, live.rows.single { it.sessionId == "b" })
            // The live list replaces the copy on the device.
            eventually { cachedList()?.single()?.sessions?.map { it.sessionId } == listOf("d", "a", "b") }
        }
    }

    @Test
    fun aCachedChatShowsBeforeItsHistoryCannotSendUntilThenAndKeepsItsRows() {
        appProcess {_, model ->
            warmUp(model)
            openAndSettle(model, ref)
            eventually { chatSlot() in store.slots }
        }
        appProcess({resumeGate = CompletableDeferred(); history = history + assistant("And one more thing", 4) }) { gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 3 }
            model.chat.openSession("g1", "a", "work", "Plan")
            val session = model.chat.sessions.first { ref in it }.getValue(ref)
            val cached = session.transcript.first { it.cached }
            assertTrue("the live history is still loading", cached.loading)
            assertEquals(listOf("Plan the release", "Here it is"), cached.entries.filterIsInstance<ChatMessage>().map { it.text })

            // Sending waits for the live session, exactly as before there was a cache.
            model.chat.editDraft(session, "Ship it").join()
            model.chat.send(session).join()
            assertTrue(gateway.submitted.isEmpty())

            gateway.resumeGate!!.complete(Unit)
            val live = session.transcript.first { !it.cached && !it.loading }
            assertEquals("rows keep their keys", cached.entries.map { it.id }, live.entries.take(cached.entries.size).map { it.id })
            assertEquals("And one more thing", (live.entries.last() as ChatMessage).text)
            model.chat.send(session).join()
            assertEquals(listOf("Ship it"), gateway.submitted)
        }
    }

    @Test
    fun aCachedChatOpensUnderTheIndicatorAndAFailedReadKeepsItWithRetry() {
        appProcess {_, model ->
            warmUp(model)
            openAndSettle(model, ref)
            eventually { chatSlot() in store.slots }
        }
        appProcess({resumeGate = CompletableDeferred(); resumeFailure = HermesException.Rpc(500L, "boom") }) { gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 3 }
            model.chat.openSession("g1", "a", "work", "Plan")
            val session = model.chat.sessions.first { ref in it }.getValue(ref)
            val copy = session.transcript.first { it.cached }
            assertEquals(HistoryView.LoadingNew, copy.historyView)
            assertFalse(copy.historyReady)

            // The read fails: the copy stays on screen, with the failure and Retry.
            gateway.resumeGate!!.complete(Unit)
            val failed = session.transcript.first { it.historyView == HistoryView.LoadNewFailed }
            assertEquals(copy.entries, failed.entries)
            assertEquals("Could not open the session. Gateway error 500: boom", failed.loadError)
            assertFalse(failed.historyReady)
            model.chat.editDraft(session, "Ship it").join()
            model.chat.send(session).join()
            assertTrue(gateway.submitted.isEmpty())

            gateway.resumeFailure = null
            model.chat.retry(session).join()
            val live = session.transcript.value
            assertEquals(HistoryView.Live, live.historyView)
            assertTrue(live.historyReady)
            assertEquals("rows keep their keys", copy.entries.map { it.id }, live.entries.take(copy.entries.size).map { it.id })
            model.chat.send(session).join()
            assertEquals(listOf("Ship it"), gateway.submitted)
        }
    }

    @Test
    fun anUncachedChatShowsTheSkeletonWhileItsHistoryLoads() {
        appProcess({resumeGate = CompletableDeferred() }) { gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 3 }
            model.chat.openSession("g1", "a", "work", "Plan")
            val session = model.chat.sessions.first { ref in it }.getValue(ref)
            eventually { gateway.calls("resumeSession").isNotEmpty() }
            assertEquals(HistoryView.Skeleton, session.transcript.value.historyView)
            gateway.resumeGate!!.complete(Unit)
            assertEquals(HistoryView.Live, session.transcript.first { !it.loading }.historyView)
        }
    }

    @Test
    fun anUnreachableGatewayShowsTheCopiesReadOnly() {
        appProcess {_, model ->
            warmUp(model)
            openAndSettle(model, ref)
            eventually { chatSlot() in store.slots }
        }
        appProcess({connectFailure = IllegalStateException("Connection refused") }) { gateway, model ->
            val cached = model.chat.recent.first { it["g1"]?.rows?.size == 3 }.getValue("g1")
            assertTrue(cached.stale)
            eventually { model.stateFor("g1") is ConnectionState.Failed }
            assertFalse(model.chat.recent.value.getValue("g1").loading)
            model.chat.openSession("g1", "a", "work", "Plan").join()
            val session = model.chat.selected.value!!
            val transcript = session.transcript.first { it.cached }
            assertFalse(transcript.loading)
            assertNull(transcript.loadError)
            model.chat.editDraft(session, "Ship it").join()
            model.chat.send(session).join()
            assertTrue(gateway.submitted.isEmpty())
            assertTrue(gateway.calls("resumeSession").isEmpty())
        }
    }

    /**
     * The emulator's cold start with the gateway down: the refused dial lands while the cached list
     * is still being grouped. The failure must not drop the grouping: the rows show, stay through
     * further failures, and the chat opens from its copy, read-only.
     */
    @Test
    fun aDialRefusedWhileTheCachedListIsGroupedKeepsTheRowsAndTheChatOpensReadOnly() {
        appProcess { _, model ->
            warmUp(model)
            openAndSettle(model, ref)
            eventually { chatSlot() in store.slots }
        }
        val trace = HoldingTrace()
        appProcess(
            trace = trace,
            configure = {
                connectGate = CompletableDeferred()
                connectFailure = IllegalStateException("Connection refused")
            },
        ) { gateway, model ->
            eventually { trace.projections.get() == 1 }
            gateway.connectGate!!.complete(Unit)
            eventually { model.stateFor("g1") == ConnectionState.Failed("Connection refused") }
            // The model handles the failure while the grouping is still held.
            delay(100)
            trace.release.countDown()

            val cached = model.chat.recent.first { it["g1"]?.rows?.size == 3 }.getValue("g1")
            assertTrue(cached.stale)
            assertFalse(cached.loading)
            assertEquals(listOf("Plan", "Notes", "Old idea"), cached.rows.map { it.title })
            // The core retries and fails again: the copy stays.
            model.apply(BridgeEvent.Connection("g1", ConnectionStatus.Reconnecting(1u, 500u, "refused")))
            model.apply(BridgeEvent.Connection("g1", ConnectionStatus.Failed("Connection refused again")))
            delay(100)
            assertEquals(3, model.chat.recent.value.getValue("g1").rows.size)
            assertEquals(ConnectionState.Failed("Connection refused again"), model.stateFor("g1"))

            model.chat.openSession("g1", "a", "work", "Plan").join()
            val session = model.chat.selected.value!!
            val transcript = session.transcript.first { it.cached }
            assertEquals(listOf("Plan the release", "Here it is"), transcript.entries.filterIsInstance<ChatMessage>().map { it.text })
            assertFalse(transcript.loading)
            assertNull(transcript.loadError)
            model.chat.editDraft(session, "Ship it").join()
            model.chat.send(session).join()
            assertTrue(gateway.submitted.isEmpty())
            assertTrue(gateway.calls("resumeSession").isEmpty())
        }
    }

    @Test
    fun aWaitingApprovalIsNeverWrittenToTheDevice() {
        appProcess {gateway, model ->
            warmUp(model)
            openAndSettle(model, ref)
            gateway.emit(ref, SessionEvent.MessageStart("turn"))
            gateway.emit(ref, SessionEvent.ApprovalRequested(ApprovalPrompt("p1", 1, "rm -rf /srv/cache", "Clean up", listOf("once", "deny"), false)))
            gateway.emit(ref, SessionEvent.MessageComplete("Waiting on you", "complete", null, null, null, null, null))
            eventually { cachedChat()?.entries?.any { it is ChatMessage && it.text == "Waiting on you" } == true }
            assertTrue(model.chat.selected.value!!.transcript.value.entries.any { it is ApprovalRequest && it.isPendingRequest })
            assertTrue(cachedChat()!!.entries.none { it is ApprovalRequest })
            assertFalse("rm -rf /srv/cache" in String(store.slots.getValue(chatSlot()), Charsets.UTF_8))
        }
    }

    @Test
    fun deletingArchivingAndRemovingDropTheirCopies() {
        appProcess {gateway, model ->
            warmUp(model)
            openAndSettle(model, ref)
            openAndSettle(model, SessionRef("g1", "b"))
            eventually { chatSlot("a") in store.slots && chatSlot("b") in store.slots }

            model.chat.delete(model.chat.target(ref, "work", "Plan"))
            eventually { chatSlot("a") !in store.slots }
            model.chat.setArchived(model.chat.target(SessionRef("g1", "b"), "work", "Notes"), true)
            eventually { chatSlot("b") !in store.slots }
            eventually { cachedList()?.single()?.sessions?.map { it.sessionId } == listOf("c") }

            model.removeGateway("g1")
            eventually { store.slots.keys.none { "g1" in it } }
        }
    }

    @Test
    fun aChatTheGatewayNoLongerHasDropsItsCopy() {
        appProcess {_, model ->
            warmUp(model)
            openAndSettle(model, ref)
            eventually { chatSlot() in store.slots }
        }
        appProcess({resumeFailure = HermesException.Refused("not_found", "No such session") }) { _, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 3 }
            model.chat.openSession("g1", "a", "work", "Plan").join()
            assertNotNull(model.chat.selected.value!!.transcript.value.loadError)
            eventually { chatSlot() !in store.slots }
        }
    }

    @Test
    fun anEditedAddressDropsTheCopiesAndWritesOnlyTheNewServersRows() {
        appProcess {gateway, model ->
            warmUp(model)
            val before = model.gateways.value.single()
            val oldOwner = chatCacheScope(before)
            gateway.sidebarGate = CompletableDeferred()
            model.updateGateway(before.copy(endpoint = "ws://127.0.0.1:2/api/ws", authToken = null))
            eventually { ChatCache.listSlot("g1") !in store.slots }
            gateway.sidebarGate!!.complete(Unit)
            eventually { ChatCache.listSlot("g1") in store.slots }
            val bytes = store.slots.getValue(ChatCache.listSlot("g1"))
            assertNull(ChatCacheCodec.decodeList(oldOwner, bytes))
            assertNotNull(ChatCacheCodec.decodeList(chatCacheScope(model.gateways.value.single()), bytes))
        }
    }

    @Test
    fun clearingFreesEveryCopyAndLeavesTheScreenAsItWas() {
        appProcess {_, model ->
            warmUp(model)
            openAndSettle(model, ref)
            eventually { chatSlot() in store.slots }
            val size = model.chatCacheSize()
            assertTrue(size > 0)
            assertEquals(size, model.clearChatCache())
            assertTrue(store.slots.isEmpty())
            assertEquals(0L, model.chatCacheSize())
            assertEquals(3, model.chat.recent.value.getValue("g1").rows.size)
        }
    }

    @Test
    fun writesStillWaitingOutTheirDelayAreFlushedWhenTheAppLeavesTheScreen() {
        appProcess(writeDelayMs = 60_000) { _, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 3 && it["g1"]?.loading == false }
            openAndSettle(model, ref)
            // The burst window: nothing written yet, so a kill now would lose both.
            delay(50)
            assertNull(store.slots[ChatCache.listSlot("g1")])
            assertNull(store.slots[chatSlot()])

            model.onBackground()
            eventually { ChatCache.listSlot("g1") in store.slots && chatSlot() in store.slots }
            assertEquals(listOf("a", "b", "c"), cachedList()?.single()?.sessions?.map { it.sessionId })
            assertEquals(listOf("Plan the release", "Here it is"), cachedChat()?.entries?.filterIsInstance<ChatMessage>()?.map { it.text })
            // Nothing else was waiting: a second flush has nothing to do.
            assertNull(model.chat.flushChatCache())
        }
    }

    @Test
    fun aLiveListThatNoLongerHasAChatForgetsItsCopyAtOnce() {
        appProcess { _, model ->
            warmUp(model)
            openAndSettle(model, ref)
            openAndSettle(model, SessionRef("g1", "b"))
            eventually { chatSlot("a") in store.slots && chatSlot("b") in store.slots }
        }
        // Elsewhere, "b" was deleted; this process has not opened it.
        appProcess({ sidebarRows = listOf(group(row("a", "Plan", 300u), row("c", "Old idea", 100u))) }) { _, model ->
            model.chat.recent.first { it["g1"]?.let { recent -> !recent.stale && !recent.loading && recent.rows.size == 2 } == true }
            eventually { chatSlot("b") !in store.slots }
            assertTrue(chatSlot("a") in store.slots)
            assertEquals(listOf("a"), indexedChats())
        }
    }

    @Test
    fun aListWithoutAProfileOrWhoseProfileFailedKeepsThatProfilesCopies() {
        val home = ProfileSummary("home", null, false, null, null)
        val both = listOf(
            group(row("a", "Plan", 300u), row("b", "Notes", 200u)),
            ProfileSessions(home, listOf(row("h", "Groceries", 250u).copy(profile = "home")), null),
        )
        appProcess({ sidebarRows = both }) { _, model ->
            model.chat.recent.first { it["g1"]?.rawGroups?.size == 2 && it["g1"]?.loading == false }
            openAndSettle(model, ref)
            openAndSettle(model, SessionRef("g1", "h"), profile = "home")
            eventually { chatSlot("a") in store.slots && ChatCache.chatSlot("g1", "home", "h") in store.slots }
        }
        // The list carries "work" and a failed read of "home": only "work" is pruned.
        appProcess({
            sidebarRows = listOf(group(row("b", "Notes", 200u)), ProfileSessions(home, emptyList(), "home is unavailable"))
        }) { _, model ->
            model.chat.recent.first { it["g1"]?.let { recent -> !recent.stale && !recent.loading } == true }
            eventually { chatSlot("a") !in store.slots }
            // The cache's IO lane runs one call at a time: once this answers, the prune has run.
            model.chatCacheSize()
            assertTrue("the other profile keeps its copy", ChatCache.chatSlot("g1", "home", "h") in store.slots)
        }
        appProcess({ sidebarRows = listOf(group(row("b", "Notes", 200u))) }) { _, model ->
            model.chat.recent.first { it["g1"]?.let { recent -> !recent.stale && !recent.loading } == true }
            model.chatCacheSize()
            assertTrue("a profile the list does not carry keeps its copy", ChatCache.chatSlot("g1", "home", "h") in store.slots)
        }
    }

    @Test
    fun aListCutAtTheLimitOnlyDropsChatsThatShouldStillBeInIt() {
        val recent = (0 until 29).map { row("r$it", "Chat $it", (1_000 - it).toULong()) }
        fun listed(model: AppModel) = model.chat.recent.value["g1"]?.rawGroups?.singleOrNull()?.sessions?.size
        appProcess({ sidebarRows = listOf(group(*(recent + row("mid", "Middle", 990u)).toTypedArray())) }) { _, model ->
            model.chat.recent.first { listed(model) == 30 && it["g1"]?.loading == false }
            openAndSettle(model, SessionRef("g1", "mid"))
            // An old chat opened from search: not in the list at all.
            openAndSettle(model, SessionRef("g1", "old"))
            eventually { chatSlot("mid") in store.slots && chatSlot("old") in store.slots }
        }
        appProcess({
            sidebarGate = CompletableDeferred()
            sidebarRows = listOf(group(*(listOf(row("new", "New", 1_001u)) + recent).toTypedArray()))
        }) { gateway, model ->
            // The copy of the list is on screen before the live one lands, as on every cold start.
            model.chat.recent.first { it["g1"]?.stale == true && listed(model) == 30 }
            gateway.sidebarGate!!.complete(Unit)
            model.chat.recent.first {
                it["g1"]?.let { recent -> !recent.stale && recent.rawGroups.single().sessions.any { row -> row.sessionId == "new" } } == true
            }
            // "mid" was newer than the new list's oldest row, so it went away on the gateway.
            eventually { chatSlot("mid") !in store.slots }
            model.chatCacheSize()
            assertTrue("a chat older than the window may still be on the gateway", chatSlot("old") in store.slots)
        }
    }

    // MARK: - Harness

    private fun indexedChats(): List<String>? =
        store.slots[ChatCache.INDEX_SLOT]?.let(ChatCacheCodec::decodeIndex)?.chats?.map { it.key.sessionId }

    private suspend fun warmUp(model: AppModel) {
        model.chat.recent.first { it["g1"]?.rows?.size == 3 && it["g1"]?.loading == false }
        eventually { ChatCache.listSlot("g1") in store.slots }
    }

    private suspend fun openAndSettle(model: AppModel, chat: SessionRef, profile: String = "work") {
        model.chat.openSession(chat.gatewayId, chat.sessionId, profile).join()
        model.chat.sessions.value.getValue(chat).transcript.first { it.entries.isNotEmpty() && !it.loading && !it.cached }
    }

    private fun chatSlot(sessionId: String = "a") = ChatCache.chatSlot("g1", "work", sessionId)

    private fun owner() = chatCacheScope(remoteGateway("g1", ENDPOINT))

    private fun cachedList(): List<ProfileSessions>? =
        store.slots[ChatCache.listSlot("g1")]?.let { ChatCacheCodec.decodeList(owner(), it) }

    private fun cachedChat(): CachedTranscript? =
        store.slots[chatSlot()]?.let { ChatCacheCodec.decodeTranscript(owner(), "work", ref, it) }

    /** One app process over the shared registry and [store]: a second call is a cold start. */
    private fun appProcess(
        configure: CacheGateway.() -> Unit = {},
        trace: SidebarTrace = SidebarTrace.None,
        writeDelayMs: Long = 0,
        block: suspend (CacheGateway, AppModel) -> Unit,
    ) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                if (manager.listGateways().none { it.id == "g1" }) manager.addGateway(remoteGateway("g1", ENDPOINT))
                val core = HermesClient(manager)
                val gateway = CacheGateway(core).apply(configure)
                val model = AppModel(
                    manager, gateway, mainDispatcher = dispatcher, ioDispatcher = dispatcher, sidebarTrace = trace,
                    chatCacheStore = store, chatCacheLimits = ChatCacheLimits(writeDelayMs = writeDelayMs),
                )
                try {
                    withTimeout(10_000) { block(gateway, model) }
                } finally {
                    gateway.release()
                    (trace as? HoldingTrace)?.release?.countDown()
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

    private fun row(id: String, title: String, updated: ULong) =
        SessionSummary(id, "work", title, updated, 100u, 2u, false, "about $id", null, "gui")

    private fun group(vararg rows: SessionSummary) =
        ProfileSessions(ProfileSummary("work", null, true, null, null), rows.toList(), null)

    private fun assistant(text: String, rowId: Long) =
        TranscriptMessage("assistant", text, null, null, null, null, rowId.toDouble(), rowId, null)

    /**
     * Holds the first grouping on its own thread until [release], however long the run takes; a
     * hold that timed out by itself would quietly test another order. `appProcess` always releases it.
     */
    private class HoldingTrace : SidebarTrace {
        val projections = AtomicInteger()
        val release = CountDownLatch(1)

        override fun <T> project(block: () -> T): T {
            if (projections.incrementAndGet() == 1) release.await()
            return block()
        }
    }

    inner class CacheGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        private val callLog = CopyOnWriteArrayList<String>()
        val submitted = CopyOnWriteArrayList<String>()
        @Volatile var connectGate: CompletableDeferred<Unit>? = null
        @Volatile var sidebarGate: CompletableDeferred<Unit>? = null
        @Volatile var resumeGate: CompletableDeferred<Unit>? = null
        @Volatile var connectFailure: Exception? = null
        @Volatile var resumeFailure: Exception? = null
        @Volatile var sidebarRows = listOf(
            group(row("a", "Plan", 300u), row("b", "Notes", 200u), row("c", "Old idea", 100u)),
        )
        var history = listOf(
            TranscriptMessage("user", "Plan the release", null, null, null, null, 1.0, 1, null),
            TranscriptMessage("assistant", "Here it is", null, null, null, null, 2.0, 2, null),
            TranscriptMessage("tool", "listed", null, "terminal", "c1", "{}", 3.0, 3, null),
        )

        fun calls(prefix: String): List<String> = callLog.filter { it.startsWith(prefix) }

        fun release() {
            connectGate?.complete(Unit)
            sidebarGate?.complete(Unit)
            resumeGate?.complete(Unit)
        }

        fun emit(ref: SessionRef, event: SessionEvent) = listener.onSessionEvent(ref.gatewayId, ref.sessionId, event)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) {
            connectGate?.await()
            connectFailure?.let { throw it }
        }

        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = sidebarRows.map { it.profile }

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> {
            callLog += "sidebar"
            sidebarGate?.await()
            return sidebarRows
        }

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot {
            callLog += "resumeSession $sessionId"
            resumeGate?.await()
            resumeFailure?.let { throw it }
            return SessionSnapshot(
                sessionId, sessionId, profile ?: "work", false, 1, 1, history.size.toUInt(), history, emptyList(),
                emptySessionInfo.copy(title = sidebarRows.flatMap { it.sessions }.firstOrNull { it.sessionId == sessionId }?.title),
            )
        }

        override suspend fun submitPrompt(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            text: String,
            attachments: List<PromptAttachment>,
        ): SubmitReceipt {
            submitted += text
            return SubmitReceipt("admission", "queued", "submission", 1)
        }

        override suspend fun deleteSession(gatewayId: String, sessionId: String, profile: String?): SessionEditOutcome {
            drop(sessionId)
            return SessionEditOutcome(sessionId, null, null, null, listOf(sessionId), false)
        }

        override suspend fun setSessionArchived(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            archived: Boolean,
        ): SessionEditOutcome {
            if (archived) drop(sessionId)
            return SessionEditOutcome(sessionId, 1, null, archived, emptyList(), false)
        }

        override suspend fun setSessionUnread(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            unread: Boolean,
        ): SessionEditOutcome = SessionEditOutcome(sessionId, 1, null, null, emptyList(), false)

        private fun drop(sessionId: String) {
            sidebarRows = sidebarRows.map { group -> group.copy(sessions = group.sessions.filterNot { it.sessionId == sessionId }) }
        }
    }

    private companion object {
        const val ENDPOINT = "ws://127.0.0.1:1/api/ws"
    }
}
