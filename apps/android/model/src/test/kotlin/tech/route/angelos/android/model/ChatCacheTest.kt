package tech.route.angelos.android.model

import tech.route.angelos.android.core.ClarifyQuestion
import tech.route.angelos.android.core.MessageFile
import tech.route.angelos.android.core.MessageFileKind
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.TodoItem
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** The chat cache's pure rules: format, versioning, merge, limits and isolation. */
class ChatCacheTest {
    private val gateway = remoteGateway("g1", "wss://home.example/api/ws")
    private val scope = chatCacheScope(gateway)
    private val ref = SessionRef("g1", "s1")

    // MARK: - Format

    @Test
    fun aListRoundTripsWhatTheRowsDrawAndNeverARunningTurnOrAnError() {
        val groups = listOf(
            ProfileSessions(
                profile = ProfileSummary("work", "Work", true, "gpt", "openai", description = "not kept", path = "/home/work"),
                sessions = listOf(
                    row("a", title = "Pinned plan", pinned = true),
                    row("b", title = null, unread = true).copy(running = true, preview = "waiting", model = "m"),
                ),
                error = "profile failed",
                messaging = listOf(
                    row("t", title = "Telegram DM").copy(source = "telegram", chatId = "42", chatType = "dm", threadId = "7", threadName = "Topic"),
                ),
                messagingError = "partial",
            ),
        )
        val decoded = ChatCacheCodec.decodeList(scope, ChatCacheCodec.encodeList(scope, groups, 1_000))
        assertNotNull(decoded)
        val group = decoded!!.single()
        assertEquals(ProfileSummary("work", "Work", true, "gpt", "openai"), group.profile)
        assertEquals(groups[0].sessions[0], group.sessions[0])
        assertEquals(groups[0].sessions[1].copy(running = false), group.sessions[1])
        assertEquals(groups[0].messaging, group.messaging)
        assertNull(group.error)
        assertNull(group.messagingError)
    }

    @Test
    fun approvalsDecodeBeforeAndAfterGenerationsWereCached() {
        val old = """{"v":1,"kind":"chat","scope":"g","profile":"default","session":"s1","saved":0,
            "entries":[{"t":"approval","prompt":"p1","command":"ls","description":"","choices":["once"],"resolution":"once"}]}""".toByteArray()
        val legacy = ApprovalRequest(ref, "p1", "ls", "", listOf("once"), resolution = "once")
        assertEquals(legacy, ChatCacheCodec.decodeTranscript("g", "default", ref, old)!!.entries.single())
        val current = legacy.copy(executionGeneration = 2, occurrence = 1)
        val rows = listOf(legacy, current)
        val bytes = ChatCacheCodec.encodeTranscript(scope, "work", "s1", null, rows, 0, MB)!!
        assertEquals(rows, ChatCacheCodec.decodeTranscript(scope, "work", ref, bytes)!!.entries)
    }

    @Test
    fun aTranscriptRoundTripsMessagesToolsNoticesAndSettledPrompts() {
        val entries = settledTimeline()
        val bytes = ChatCacheCodec.encodeTranscript(scope, "work", "s1", "Plan", entries, 5_000, MB)!!
        val decoded = ChatCacheCodec.decodeTranscript(scope, "work", ref, bytes)!!
        assertEquals("Plan", decoded.title)
        assertEquals(5_000L, decoded.savedAtMs)
        assertEquals(entries, decoded.entries)
    }

    @Test
    fun waitingPromptsRunningToolsAndSentImageCopiesAreNeverCached() {
        val preview = File("/data/user/0/app/cache/chat-attachments/secret-photo.png")
        val entries = listOf(
            ChatMessage(
                ChatMessage.Role.User, "See this", attachments = listOf("photo.png"), date = 1.0, id = "m1",
                sent = listOf(SentAttachment("photo.png", "image/png", 10, preview = preview)),
            ),
            ToolCall("tool-run", "run", "terminal", "{}", startedAt = 2.0),
            ApprovalRequest(ref, "p-wait", "rm -rf build", "Clean", listOf("once", "deny")),
            ClarifyRequest(ref, "q-wait", listOf(ClarifyQuestion("q", "Which?", listOf("a"), false)), batch = false),
            Notice(Notice.Kind.Info, "Done", id = "n1"),
        )
        val bytes = ChatCacheCodec.encodeTranscript(scope, "work", "s1", null, entries, 0, MB)!!
        val text = String(bytes, Charsets.UTF_8)
        assertFalse("a waiting approval was cached", "rm -rf build" in text)
        assertFalse("a waiting question was cached", "Which?" in text)
        assertFalse("a sent image's private copy was cached", "secret-photo" in text)
        val decoded = ChatCacheCodec.decodeTranscript(scope, "work", ref, bytes)!!.entries
        assertEquals(listOf("m1", "n1"), decoded.map { it.id })
        assertTrue(decoded.none { it.isPendingRequest })
        assertEquals(listOf("photo.png"), (decoded[0] as ChatMessage).attachments)
        assertTrue((decoded[0] as ChatMessage).sent.isEmpty())
        // Nothing left worth keeping is no payload at all.
        assertNull(ChatCacheCodec.encodeTranscript(scope, "work", "s1", null, entries.subList(1, 4), 0, MB))
    }

    @Test
    fun anUnknownVersionCorruptOrForeignPayloadIsAMiss() {
        val list = ChatCacheCodec.encodeList(scope, listOf(group("work", row("a"))), 0)
        val chat = ChatCacheCodec.encodeTranscript(scope, "work", "s1", null, settledTimeline(), 0, MB)!!
        val text = String(chat, Charsets.UTF_8)
        // Another format version, kind, owner, profile or session.
        assertNull(ChatCacheCodec.decodeList(scope, String(list, Charsets.UTF_8).replace("\"v\":1", "\"v\":2").toByteArray()))
        assertNull(ChatCacheCodec.decodeList(scope, chat))
        assertNull(ChatCacheCodec.decodeTranscript(scope, "work", ref, list))
        assertNull(ChatCacheCodec.decodeList(chatCacheScope(remoteGateway("g2", "wss://home.example/api/ws")), list))
        assertNull(ChatCacheCodec.decodeTranscript(scope, "default", ref, chat))
        assertNull(ChatCacheCodec.decodeTranscript(scope, "work", SessionRef("g1", "other"), chat))
        // Truncated, garbled, empty, not JSON, an unknown entry, and a repeated id.
        assertNull(ChatCacheCodec.decodeTranscript(scope, "work", ref, chat.copyOf(chat.size / 2)))
        assertNull(ChatCacheCodec.decodeTranscript(scope, "work", ref, ByteArray(64) { 0x7f }))
        assertNull(ChatCacheCodec.decodeTranscript(scope, "work", ref, ByteArray(0)))
        assertNull(ChatCacheCodec.decodeIndex("not json".toByteArray()))
        assertNull(ChatCacheCodec.decodeTranscript(scope, "work", ref, text.replace("\"t\":\"notice\"", "\"t\":\"later\"").toByteArray()))
        assertNull(ChatCacheCodec.decodeTranscript(scope, "work", ref, text.replace("\"id\":\"n1\"", "\"id\":\"m1\"").toByteArray()))
    }

    @Test
    fun theOwnerFollowsTheGatewaysAddressNotItsName() {
        assertEquals(scope, chatCacheScope(gateway.copy(name = "Renamed", operatorName = "Bo", isActive = true)))
        assertNotEquals(scope, chatCacheScope(gateway.copy(endpoint = "wss://other.example/api/ws")))
        assertNotEquals(scope, chatCacheScope(gateway.copy(mode = "ssh", sshHost = "box")))
        assertNotEquals(scope, chatCacheScope(gateway.copy(id = "g2")))
    }

    @Test
    fun aLongTranscriptKeepsItsNewestEntriesWithinTheCap() {
        val entries = List(200) { ChatMessage(ChatMessage.Role.Assistant, "reply $it ".repeat(20), date = it.toDouble(), id = "m$it") }
        val bytes = ChatCacheCodec.encodeTranscript(scope, "work", "s1", null, entries, 0, 8_000)!!
        assertTrue("payload is ${bytes.size} bytes", bytes.size <= 8_000)
        val kept = ChatCacheCodec.decodeTranscript(scope, "work", ref, bytes)!!.entries
        assertTrue(kept.size in 2 until 200)
        assertEquals(entries.takeLast(kept.size), kept)
        // An entry larger than the cap on its own keeps nothing.
        assertNull(ChatCacheCodec.encodeTranscript(scope, "work", "s1", null, entries.takeLast(1), 0, 100))
    }

    @Test
    fun theIndexRoundTrips() {
        val index = ChatCacheIndex(
            lists = mapOf("g1" to 120L),
            chats = listOf(ChatCacheIndex.Entry(ChatCacheIndex.Key("g1", "work", "s1"), 50, 900)),
        )
        assertEquals(index, ChatCacheCodec.decodeIndex(ChatCacheCodec.encodeIndex(index)))
    }

    // MARK: - Limits

    @Test
    fun evictionKeepsTheMostRecentlyOpenedChatsWithinCountAndSize() {
        var index = ChatCacheIndex().withList("g1", 100)
        for (i in 1..5) index = index.stored(key("s$i"), bytes = 400, nowMs = i.toLong())
        index = index.opened(key("s1"), nowMs = 10)
        val (byCount, droppedByCount) = index.evicting(ChatCacheLimits(maxChats = 3, maxTotalBytes = 10_000))
        assertEquals(listOf("s1", "s5", "s4"), byCount.chats.map { it.key.sessionId })
        assertEquals(setOf("s3", "s2"), droppedByCount.map { it.sessionId }.toSet())
        val (bySize, droppedBySize) = index.evicting(ChatCacheLimits(maxChats = 20, maxTotalBytes = 1_000))
        assertEquals(listOf("s1", "s5"), bySize.chats.map { it.key.sessionId })
        assertEquals(listOf("s2", "s3", "s4"), droppedBySize.map { it.sessionId })
        assertEquals(900L, bySize.totalBytes)
    }

    // MARK: - Merge

    @Test
    fun liveEntriesWinTakeTheCachedIdsAndDropWhatTheGatewayDeleted() {
        val kept = ChatMessage(ChatMessage.Role.User, "Hello", date = 1.0, rowId = 1, id = "cached-1")
        val edited = ChatMessage(ChatMessage.Role.Assistant, "Old answer", date = 2.0, rowId = 2, id = "cached-2")
        val deleted = ChatMessage(ChatMessage.Role.User, "Gone", date = 3.0, rowId = 3, id = "cached-3")
        val local = ChatMessage(ChatMessage.Role.User, "Sent here", date = 4.0, id = "cached-4")
        val notice = Notice(Notice.Kind.Info, "Earlier messages were compacted.", id = "cached-n")
        val tool = ToolCall("tool-c1", "c1", "terminal", "{}", output = "ok", status = ToolCall.Status.Completed, startedAt = 5.0)
        val cached = listOf(notice, kept, edited, deleted, local, tool)

        val live = listOf(
            Notice(Notice.Kind.Info, "Earlier messages were compacted."),
            kept.copy(id = "live-1"),
            tool.copy(),
            edited.copy(text = "New answer", id = "live-2"),
            local.copy(rowId = 9, date = 4.0, id = "live-4"),
            ChatMessage(ChatMessage.Role.Assistant, "Brand new", date = 6.0, rowId = 10, id = "live-5"),
        )
        val merged = adoptingIds(cached, live)
        assertEquals(listOf("cached-n", "cached-1", "tool-c1", "cached-2", "cached-4", "live-5"), merged.map { it.id })
        // Unchanged entries are the cached objects; changed ones carry the live content.
        assertSame(notice, merged[0])
        assertSame(kept, merged[1])
        assertSame(tool, merged[2])
        assertEquals("New answer", (merged[3] as ChatMessage).text)
        assertEquals(9L, (merged[4] as ChatMessage).rowId)
        assertTrue(merged.none { it.id == "cached-3" })
        // Repeats match in order, and never produce a repeated id.
        val twice = listOf(local, local.copy(id = "cached-5"))
        assertEquals(listOf("cached-4", "cached-5"), adoptingIds(twice, listOf(local.copy(id = "a"), local.copy(id = "b"))).map { it.id })
        assertEquals(live, adoptingIds(emptyList(), live))
    }

    @Test
    fun aMergeThatWouldRepeatAnIdKeepsTheLiveIds() {
        val cached = listOf(ChatMessage(ChatMessage.Role.User, "Hi", date = 1.0, rowId = 1, id = "tool-x"))
        val live = listOf(
            ChatMessage(ChatMessage.Role.User, "Hi", date = 1.0, rowId = 1, id = "live"),
            ToolCall("tool-x", "x", "terminal", "{}", status = ToolCall.Status.Completed, startedAt = 1.0),
        )
        assertSame(live, adoptingIds(cached, live))
    }

    // MARK: - The cache itself

    @Test
    fun aWrittenListAndChatReadBackAndEveryWriteIsSealedThroughTheStore() = withCache { store, cache ->
        cache.saveList("g1") { listOf(group("work", row("a", title = "Plan"))) }
        cache.saveTranscript(ref, "work") { "Plan" to settledTimeline() }
        eventually { store.slots.keys.containsAll(listOf(ChatCache.listSlot("g1"), ChatCache.chatSlot("g1", "work", "s1"))) }
        assertEquals("Plan", cache.readList("g1")!!.single().sessions.single().title)
        assertEquals(settledTimeline(), cache.readTranscript(ref, "work")!!.entries)
        assertTrue(ChatCache.INDEX_SLOT in store.slots)
    }

    @Test
    fun gatewaysAndProfilesNeverSeeEachOthersCopies() = withCache(gateways = listOf("g1", "g2")) { _, cache ->
        cache.saveList("g1") { listOf(group("work", row("a"))) }
        cache.saveTranscript(ref, "work") { null to settledTimeline() }
        eventually { cache.readTranscript(ref, "work") != null }
        assertNull(cache.readList("g2"))
        assertNull(cache.readTranscript(ref, "default"))
        assertNull(cache.readTranscript(SessionRef("g2", "s1"), "work"))
    }

    @Test
    fun aGatewayLeadingElsewhereReadsItsOldCopiesAsMissesAndDeletesThem() {
        var current = gateway
        withCache(gatewayFor = { id -> current.takeIf { it.id == id } }) { store, cache ->
            cache.saveList("g1") { listOf(group("work", row("a"))) }
            eventually { ChatCache.listSlot("g1") in store.slots }
            current = gateway.copy(endpoint = "wss://elsewhere.example/api/ws")
            assertNull(cache.readList("g1"))
            assertFalse(ChatCache.listSlot("g1") in store.slots)
        }
    }

    @Test
    fun forgettingAGatewayOrAChatRemovesOnlyThoseCopies() = withCache(gateways = listOf("g1", "g2")) { store, cache ->
        val other = SessionRef("g2", "s9")
        cache.saveList("g1") { listOf(group("work", row("a"))) }
        cache.saveList("g2") { listOf(group("work", row("b"))) }
        cache.saveTranscript(ref, "work") { null to settledTimeline() }
        cache.saveTranscript(SessionRef("g1", "s2"), "work") { null to settledTimeline() }
        cache.saveTranscript(other, "work") { null to settledTimeline() }
        eventually { store.slots.size == 6 }

        cache.forgetSession(SessionRef("g1", "s2"), "work")
        eventually { ChatCache.chatSlot("g1", "work", "s2") !in store.slots }
        cache.forgetGateway("g1")
        eventually { ChatCache.listSlot("g1") !in store.slots }
        assertEquals(setOf(ChatCache.INDEX_SLOT, ChatCache.listSlot("g2"), ChatCache.chatSlot("g2", "work", "s9")), store.slots.keys)
        assertNotNull(cache.readTranscript(other, "work"))
        val index = ChatCacheCodec.decodeIndex(store.slots.getValue(ChatCache.INDEX_SLOT))!!
        assertEquals(setOf("g2"), index.lists.keys)
        assertEquals(listOf("s9"), index.chats.map { it.key.sessionId })
    }

    @Test
    fun aWriteWaitingWhenItsGatewayIsForgottenNeverLands() = withCache(delayMs = 200) { store, cache ->
        cache.saveTranscript(ref, "work") { null to settledTimeline() }
        cache.forgetGateway("g1")
        delay(400)
        assertTrue(store.slots.keys.none { it.startsWith("chat") })
    }

    @Test
    fun clearWipesEverythingAndReportsTheBytesFreed() = withCache { store, cache ->
        cache.saveList("g1") { listOf(group("work", row("a"))) }
        cache.saveTranscript(ref, "work") { null to settledTimeline() }
        eventually { store.slots.size == 3 }
        val size = cache.sizeBytes()
        assertTrue(size > 0)
        assertEquals(size, cache.clear())
        assertTrue(store.slots.isEmpty())
        assertEquals(0L, cache.sizeBytes())
        assertNull(cache.readList("g1"))
    }

    @Test
    fun theLeastRecentlyOpenedChatsAreEvictedFromDisk() = withCache(limits = ChatCacheLimits(maxChats = 2, writeDelayMs = 0)) { store, cache ->
        for (id in listOf("s1", "s2", "s3")) {
            val chat = SessionRef("g1", id)
            cache.noteOpened(chat, "work")
            cache.saveTranscript(chat, "work") { null to settledTimeline() }
            eventually { ChatCache.chatSlot("g1", "work", id) in store.slots }
        }
        eventually { ChatCache.chatSlot("g1", "work", "s1") !in store.slots }
        assertNotNull(cache.readTranscript(SessionRef("g1", "s3"), "work"))
        // Opening s2 again keeps it over s3 when s4 arrives.
        cache.noteOpened(SessionRef("g1", "s2"), "work")
        cache.noteOpened(SessionRef("g1", "s4"), "work")
        eventually { ChatCache.chatSlot("g1", "work", "s3") !in store.slots }
        assertTrue(ChatCache.chatSlot("g1", "work", "s2") in store.slots)
    }

    @Test
    fun anUnreadableIndexWipesWhatItCanNoLongerAccountFor() = withCache { store, cache ->
        store.write(ChatCache.chatSlot("g1", "work", "orphan"), "sealed".toByteArray())
        store.write(ChatCache.INDEX_SLOT, "garbled".toByteArray())
        cache.noteOpened(ref, "work")
        eventually { ChatCache.chatSlot("g1", "work", "orphan") !in store.slots }
        assertNotNull(ChatCacheCodec.decodeIndex(store.slots.getValue(ChatCache.INDEX_SLOT)))
    }

    @Test
    fun aFailingStoreIsAMissNeverAnError() {
        val failing = object : ChatCacheStore {
            override fun read(slot: String): ByteArray? = throw IllegalStateException("disk")
            override fun write(slot: String, value: ByteArray): Boolean = throw IllegalStateException("disk")
            override fun delete(slot: String) = throw IllegalStateException("disk")
            override fun clear(): Long = throw IllegalStateException("disk")
            override fun sizeBytes(): Long = throw IllegalStateException("disk")
        }
        withCache(store = failing) { _, cache ->
            cache.saveTranscript(ref, "work") { null to settledTimeline() }
            cache.noteOpened(ref, "work")
            cache.forgetGateway("g1")
            assertNull(cache.readList("g1"))
            assertNull(cache.readTranscript(ref, "work"))
            assertEquals(0L, cache.clear())
            assertEquals(0L, cache.sizeBytes())
        }
    }

    @Test
    fun aBurstWritesOnceWithTheSnapshotTakenWhenTheDelayEnds() = withCache(delayMs = 150) { store, cache ->
        val snapshots = AtomicInteger()
        var title = "first"
        repeat(10) {
            cache.saveTranscript(ref, "work") {
                snapshots.incrementAndGet()
                title to settledTimeline()
            }
        }
        title = "last"
        eventually { ChatCache.chatSlot("g1", "work", "s1") in store.slots }
        assertEquals(1, snapshots.get())
        assertEquals("last", cache.readTranscript(ref, "work")!!.title)
    }

    @Test
    fun noCacheStoreKeepsNothing() = withCache(store = NoChatCacheStore) { _, cache ->
        assertFalse(cache.isEnabled)
        cache.saveList("g1") { listOf(group("work", row("a"))) }
        assertNull(cache.readList("g1"))
        assertEquals(0L, cache.clear())
    }

    // MARK: - Fixtures

    private fun settledTimeline(): List<TimelineEntry> = listOf(
        ChatMessage(ChatMessage.Role.User, "Plan the release", operatorName = "Ana", date = 1.5, rowId = 1, id = "m1"),
        ChatMessage(
            ChatMessage.Role.Assistant, "Here it is", reasoning = "Thinking", date = 2.25, rowId = 2, id = "m2",
            files = listOf(MessageFile("/srv/plan.pdf", "plan.pdf", MessageFileKind.DOCUMENT)),
        ),
        ToolCall(
            "tool-c1", "c1", "terminal", """{"command":"ls"}""", context = "ls", output = "a\nb", summary = "2 files",
            inlineDiff = "@@", todos = listOf(TodoItem("t1", "Ship", "completed")), status = ToolCall.Status.Completed,
            startedAt = 3.0, finishedAt = 3.5, reportedDuration = 0.5,
        ),
        ToolCall("tool-c2", "c2", "write_file", "{}", status = ToolCall.Status.Interrupted, startedAt = 4.0, resultNotStored = true),
        ApprovalRequest(ref, "p1", "rm build", "Clean", listOf("once", "deny"), resolution = "once"),
        ClarifyRequest(
            ref, "q1", listOf(ClarifyQuestion("q", "Which?", listOf("a", "b"), true)), batch = true,
            locked = mapOf("q" to "a"), resolution = ClarifyRequest.Resolution.Submitted(mapOf("q" to "a")),
        ),
        ClarifyRequest(ref, "q2", emptyList(), batch = false, resolution = ClarifyRequest.Resolution.Cancelled),
        ClarifyRequest(ref, "q3", emptyList(), batch = false, resolution = ClarifyRequest.Resolution.Settled),
        SideTaskAnswer("btw", "b1", "why?", "because", date = 5.0, id = "side-1"),
        Notice(Notice.Kind.Warning, "Careful", id = "n1"),
    )

    private fun key(sessionId: String) = ChatCacheIndex.Key("g1", "work", sessionId)

    private fun row(id: String, title: String? = id.uppercase(), pinned: Boolean = false, unread: Boolean = false) =
        SessionSummary(id, "work", title, 200u, 100u, 2u, false, null, null, "gui", pinned = pinned, unread = unread)

    private fun group(profile: String, vararg rows: SessionSummary) =
        ProfileSessions(ProfileSummary(profile, null, true, null, null), rows.toList(), null)

    private fun withCache(
        store: ChatCacheStore = InMemoryChatCacheStore(),
        gateways: List<String> = listOf("g1"),
        gatewayFor: ((String) -> tech.route.angelos.android.core.GatewayConfig?)? = null,
        delayMs: Long = 0,
        limits: ChatCacheLimits = ChatCacheLimits(writeDelayMs = delayMs),
        block: suspend (InMemoryChatCacheStore, ChatCache) -> Unit,
    ) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { model ->
            Executors.newFixedThreadPool(2).asCoroutineDispatcher().use { io ->
                runBlocking(model) {
                    val scope = CoroutineScope(SupervisorJob() + model)
                    val lookup = gatewayFor ?: { id -> gateways.firstOrNull { it == id }?.let { remoteGateway(it, "wss://home.example/api/ws") } }
                    val cache = ChatCache(store, scope, io, lookup, limits)
                    try {
                        withTimeout(10_000) { block(store as? InMemoryChatCacheStore ?: InMemoryChatCacheStore(), cache) }
                    } finally {
                        scope.cancel()
                    }
                }
            }
        }
    }

    private suspend fun eventually(condition: suspend () -> Boolean) {
        repeat(400) {
            if (condition()) return
            delay(5)
        }
        assertTrue("Condition was not met before timeout", condition())
    }

    private companion object {
        const val MB = 1024 * 1024
    }
}
