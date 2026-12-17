package tech.route.angelos.android.model

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The restore slot's format, its place in the cache index, and the cache's own writes of it. */
class ChatRestoreCodecTest {
    private val a = ChatCacheIndex.Key("g1", "work", "a")
    private val b = ChatCacheIndex.Key("g1", "home", "b")
    private val other = ChatCacheIndex.Key("g2", "work", "a")
    private val scopes = mapOf("g1" to "scope-1", "g2" to "scope-2")

    @Test
    fun theDataRoundTripsForTheGatewaysItWasSavedFor() {
        val data = ChatRestoreData(focus = a, drafts = mapOf(a to "half a thought", b to "line one\nline two ✓", other to "elsewhere"))
        val bytes = ChatCacheCodec.encodeRestore(data, scopes::get, savedAtMs = 7, maxBytes = 10_000)
        assertEquals(data, ChatCacheCodec.decodeRestore(bytes, scopes::get))
        // g2 now leads elsewhere: only g1's chats come back, and the focus stays with g1.
        assertEquals(
            ChatRestoreData(a, mapOf(a to "half a thought", b to "line one\nline two ✓")),
            ChatCacheCodec.decodeRestore(bytes) { if (it == "g1") "scope-1" else "another-server" },
        )
        // The focus alone is dropped when its gateway moved; the text of the others stays.
        assertEquals(
            ChatRestoreData(null, mapOf(other to "elsewhere")),
            ChatCacheCodec.decodeRestore(bytes) { if (it == "g2") "scope-2" else "another-server" },
        )
        // A removed gateway (no scope) is not written at all.
        val written = String(ChatCacheCodec.encodeRestore(data, { scopes[it].takeIf { _ -> it == "g1" } }, 0, 10_000), Charsets.UTF_8)
        assertFalse("elsewhere" in written)
        assertFalse("g2" in written)
        assertTrue(written.contains("\"v\":${ChatCacheCodec.RESTORE_VERSION}"))
    }

    @Test
    fun anotherVersionKindOrJunkReadsAsNothing() {
        fun json(vararg pairs: Pair<String, Any?>) = SettingsJson.write(mapOf(*pairs)).toByteArray(Charsets.UTF_8)
        val chat = mapOf("gw" to "g1", "scope" to "scope-1", "profile" to "work", "session" to "a", "text" to "hi")
        assertNull(ChatCacheCodec.decodeRestore(json("v" to 2L, "kind" to "restore", "drafts" to listOf(chat)), scopes::get))
        assertNull(ChatCacheCodec.decodeRestore(json("v" to 1L, "kind" to "layout", "drafts" to listOf(chat)), scopes::get))
        assertNull(ChatCacheCodec.decodeRestore("{\"v\":1,".toByteArray(), scopes::get))
        assertNull(ChatCacheCodec.decodeRestore(json("v" to 1L, "kind" to "restore", "drafts" to listOf(mapOf("gw" to "g1"))), scopes::get))
        assertEquals(
            ChatRestoreData(drafts = mapOf(a to "hi")),
            ChatCacheCodec.decodeRestore(json("v" to 1L, "kind" to "restore", "drafts" to listOf(chat)), scopes::get),
        )
    }

    @Test
    fun anOversizedPayloadDropsTheOldestTextFirstAndKeepsTheFocus() {
        val big = "x".repeat(400)
        val drafts = linkedMapOf(a to big, b to big, other to big)
        val data = ChatRestoreData(focus = a, drafts = drafts)
        val bytes = ChatCacheCodec.encodeRestore(data, scopes::get, 0, maxBytes = 1_200)
        assertTrue(bytes.size <= 1_200)
        val back = checkNotNull(ChatCacheCodec.decodeRestore(bytes, scopes::get))
        assertEquals("the first (newest) texts stay", listOf(a, b), back.drafts.keys.toList())
        assertEquals(a, back.focus)
    }

    @Test
    fun theTextIsNeverMoreThanTheTextAndTheKeysOfItsChat() {
        val written = String(
            ChatCacheCodec.encodeRestore(ChatRestoreData(a, mapOf(a to "just words")), scopes::get, 5, 10_000),
            Charsets.UTF_8,
        )
        val parsed = SettingsJson.parse(written) as Map<*, *>
        assertEquals(setOf("v", "kind", "saved", "focus", "drafts"), parsed.keys)
        val draft = (parsed["drafts"] as List<*>).single() as Map<*, *>
        assertEquals(setOf("gw", "scope", "profile", "session", "text"), draft.keys)
    }

    @Test
    fun theIndexAccountsForTheSlotAndAnOlderIndexReadsItAsNone() {
        val index = ChatCacheIndex(layout = 3, restore = 5, lists = mapOf("g1" to 7))
        assertEquals(15L, index.totalBytes)
        assertEquals(index, ChatCacheCodec.decodeIndex(ChatCacheCodec.encodeIndex(index)))
        val older = SettingsJson.write(mapOf("v" to 1L, "kind" to "index", "layout" to 3L, "lists" to emptyList<Any>(), "chats" to emptyList<Any>()))
        assertEquals(0L, ChatCacheCodec.decodeIndex(older.toByteArray())?.restore)
    }

    @Test
    fun theCacheWritesReadsAndDeletesTheSlotAndKeepsTheIndexRight() = runBlocking {
        val store = InMemoryChatCacheStore()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val cache = ChatCache(
                store, scope, Dispatchers.Unconfined, { id -> scopes[id]?.let { remoteGateway(id, "ws://127.0.0.1:1/api/ws") } },
                ChatCacheLimits(writeDelayMs = 60_000, maxChats = 2),
            )
            val data = ChatRestoreData(a, linkedMapOf(a to "one", b to "two", other to "three"))
            // Delayed: nothing yet; flushed: written, and capped to the newest two.
            cache.saveRestore { data }
            assertNull(store.slots[ChatCache.RESTORE_SLOT])
            cache.flush()?.join()
            val stored = checkNotNull(store.slots[ChatCache.RESTORE_SLOT])
            assertEquals(stored.size.toLong(), ChatCacheCodec.decodeIndex(store.slots.getValue(ChatCache.INDEX_SLOT))?.restore)
            assertEquals(listOf(a, b), cache.readRestore()?.drafts?.keys?.toList())

            // Nothing left to keep: written at once, and the slot goes with its bytes in the index.
            cache.saveRestore(immediate = true) { ChatRestoreData() }
            assertNull(store.slots[ChatCache.RESTORE_SLOT])
            assertEquals(0L, ChatCacheCodec.decodeIndex(store.slots.getValue(ChatCache.INDEX_SLOT))?.restore)

            // A snapshot that is not settled (null) writes nothing.
            cache.saveRestore(immediate = true) { null }
            assertNull(store.slots[ChatCache.RESTORE_SLOT])

            // Clearing the cache takes it too.
            cache.saveRestore(immediate = true) { data }
            assertNotNull(store.slots[ChatCache.RESTORE_SLOT])
            cache.clear()
            assertTrue(store.slots.isEmpty())
        } finally {
            scope.cancel()
        }
    }
}
