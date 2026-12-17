package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.ProfileSessions
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** How much the chat cache keeps. */
data class ChatCacheLimits(
    /** The most recently opened chats whose timelines are kept. */
    val maxChats: Int = 20,
    /** One chat's payload; a longer timeline keeps its newest entries. */
    val maxChatBytes: Int = 2 * 1024 * 1024,
    /** Every slot together; the least recently opened chats go first. */
    val maxTotalBytes: Long = 30L * 1024 * 1024,
    /** How long a settled list or chat waits before it is written, so a burst of updates writes once. */
    val writeDelayMs: Long = 1_500,
)

/**
 * What the cache holds, in a slot of its own so the limits are kept without opening every chat:
 * each gateway's list and each chat, most recently opened first. The order is the recency, so
 * two chats opened within one clock tick still keep theirs.
 */
data class ChatCacheIndex(
    val lists: Map<String, Long> = emptyMap(),
    val chats: List<Entry> = emptyList(),
    /** The chat list's layout slot ([ChatCache.LAYOUT_SLOT]); 0 when there is none. */
    val layout: Long = 0,
    /** The focused chat and unsent text slot ([ChatCache.RESTORE_SLOT]); 0 when there is none. */
    val restore: Long = 0,
) {
    data class Key(val gatewayId: String, val profile: String, val sessionId: String)

    data class Entry(val key: Key, val openedAtMs: Long, val bytes: Long)

    val totalBytes: Long get() = layout + restore + lists.values.sum() + chats.sumOf { it.bytes }

    fun withLayout(bytes: Long): ChatCacheIndex = copy(layout = bytes)

    fun withRestore(bytes: Long): ChatCacheIndex = copy(restore = bytes)

    fun opened(key: Key, nowMs: Long): ChatCacheIndex {
        val bytes = chats.firstOrNull { it.key == key }?.bytes ?: 0
        return copy(chats = listOf(Entry(key, nowMs, bytes)) + chats.filterNot { it.key == key })
    }

    /** A chat written without being opened first counts as opened now. */
    fun stored(key: Key, bytes: Long, nowMs: Long): ChatCacheIndex {
        val at = chats.indexOfFirst { it.key == key }
        if (at < 0) return copy(chats = listOf(Entry(key, nowMs, bytes)) + chats)
        return copy(chats = chats.toMutableList().also { it[at] = it[at].copy(bytes = bytes) })
    }

    fun without(key: Key): ChatCacheIndex = copy(chats = chats.filterNot { it.key == key })

    fun withList(gatewayId: String, bytes: Long): ChatCacheIndex = copy(lists = lists + (gatewayId to bytes))

    fun withoutGateway(gatewayId: String): ChatCacheIndex =
        copy(lists = lists - gatewayId, chats = chats.filterNot { it.key.gatewayId == gatewayId })

    /**
     * This index within [limits] and the chats that must go: those opened longer ago than the
     * newest [ChatCacheLimits.maxChats], then the least recently opened until the total fits.
     */
    fun evicting(limits: ChatCacheLimits): Pair<ChatCacheIndex, List<Key>> {
        val kept = chats.take(limits.maxChats).toMutableList()
        val dropped = chats.drop(limits.maxChats).mapTo(mutableListOf()) { it.key }
        var total = layout + restore + lists.values.sum() + kept.sumOf { it.bytes }
        while (total > limits.maxTotalBytes && kept.isNotEmpty()) {
            val oldest = kept.removeAt(kept.lastIndex)
            total -= oldest.bytes
            dropped += oldest.key
        }
        return copy(chats = kept) to dropped
    }
}

/**
 * The on-device chat cache: each gateway's chat list and the timelines of the chats opened most
 * recently, so a cold start draws them at once and the live reads that follow reconcile in place.
 * It never decides what is shown: [ChatController] shows a copy only while nothing live is there,
 * and live data always replaces it. Its keys are the gateway (and the address it dials, through
 * [chatCacheScope]), the profile and the session, so nothing crosses between gateways or profiles.
 *
 * Disk and crypto work runs one call at a time on an IO lane, so a removal always lands after any
 * write that began before it. A write waits [ChatCacheLimits.writeDelayMs] and takes its snapshot
 * only then, on the model dispatcher: a burst of updates writes once, and never mid-stream. Every
 * slot is named in the index before it is written and dropped from it only after it is deleted,
 * so nothing on disk escapes [clear] or the limits.
 */
class ChatCache internal constructor(
    private val store: ChatCacheStore,
    private val scope: CoroutineScope,
    ioDispatcher: CoroutineDispatcher,
    private val gatewayFor: (String) -> GatewayConfig?,
    private val limits: ChatCacheLimits = ChatCacheLimits(),
    private val clock: () -> Long = System::currentTimeMillis,
) {
    val isEnabled: Boolean get() = store !== NoChatCacheStore

    /** One call at a time; a dispatcher that cannot be limited (`Unconfined` in tests) runs them in its caller's order. */
    private val io: CoroutineDispatcher by lazy {
        try {
            ioDispatcher.limitedParallelism(1)
        } catch (_: UnsupportedOperationException) {
            ioDispatcher
        }
    }

    /** On the IO lane only; `null` until first needed. */
    private var index: ChatCacheIndex? = null

    /** Writes waiting out their delay, by slot; on the model dispatcher only. */
    private val pending = mutableMapOf<String, Pending>()

    private class Pending(val gatewayId: String, val job: Job, val work: suspend () -> Unit)

    // MARK: - Chat lists

    suspend fun readList(gatewayId: String): List<ProfileSessions>? {
        if (!isEnabled) return null
        val owner = gatewayFor(gatewayId)?.let(::chatCacheScope) ?: return null
        return withContext(io) { readSlot(listSlot(gatewayId)) { ChatCacheCodec.decodeList(owner, it) } }
    }

    /** Writes the list [snapshot] returns once the delay passes (`null`: nothing to write). */
    fun saveList(gatewayId: String, snapshot: () -> List<ProfileSessions>?) {
        if (!isEnabled) return
        schedule(listSlot(gatewayId), gatewayId) {
            val owner = gatewayFor(gatewayId)?.let(::chatCacheScope) ?: return@schedule
            val groups = snapshot() ?: return@schedule
            val now = clock()
            onIo {
                val bytes = ChatCacheCodec.encodeList(owner, groups, now)
                if (saveIndex(loadIndex().withList(gatewayId, bytes.size.toLong()))) store.write(listSlot(gatewayId), bytes)
            }
        }
    }

    // MARK: - The chat list's layout

    /** The layout an earlier run left, its gateways' parts only while they still lead where they did. */
    suspend fun readLayout(): ChatListLayout? {
        if (!isEnabled) return null
        return withContext(io) { readSlot(LAYOUT_SLOT) { ChatCacheCodec.decodeLayout(it, ::scopeOf) } }
    }

    /** Writes the layout [snapshot] returns once the delay passes; one slot for every gateway. */
    fun saveLayout(snapshot: () -> ChatListLayout?) {
        if (!isEnabled) return
        schedule(LAYOUT_SLOT, gatewayId = "") {
            val layout = snapshot() ?: return@schedule
            val scopes = layout.gateways.keys.associateWith(::scopeOf)
            val now = clock()
            onIo {
                val bytes = ChatCacheCodec.encodeLayout(layout, scopes::get, now)
                if (saveIndex(loadIndex().withLayout(bytes.size.toLong()))) store.write(LAYOUT_SLOT, bytes)
            }
        }
    }

    private fun scopeOf(gatewayId: String): String? = gatewayFor(gatewayId)?.let(::chatCacheScope)

    // MARK: - The chat on screen and unsent text

    /** What an earlier run left, its chats only while their gateways still lead where they did. */
    suspend fun readRestore(): ChatRestoreData? {
        if (!isEnabled) return null
        return withContext(io) { readSlot(RESTORE_SLOT) { ChatCacheCodec.decodeRestore(it, ::scopeOf) } }
    }

    /**
     * Writes the data [snapshot] returns once the delay passes (`null`: nothing to write); none left
     * deletes the slot. [immediate] skips the delay: text that was just sent or cleared must not
     * outlive a process that dies right after.
     */
    fun saveRestore(immediate: Boolean = false, snapshot: () -> ChatRestoreData?) {
        if (!isEnabled) return
        schedule(RESTORE_SLOT, gatewayId = "", delayMs = if (immediate) 0 else limits.writeDelayMs) {
            val data = snapshot()?.capped(limits.maxChats) ?: return@schedule
            val scopes = (data.drafts.keys + listOfNotNull(data.focus)).map { it.gatewayId }.distinct().associateWith(::scopeOf)
            val now = clock()
            onIo {
                if (data.isEmpty) {
                    store.delete(RESTORE_SLOT)
                    saveIndex(loadIndex().withRestore(0))
                } else {
                    val bytes = ChatCacheCodec.encodeRestore(data, scopes::get, now, limits.maxChatBytes)
                    if (saveIndex(loadIndex().withRestore(bytes.size.toLong()))) store.write(RESTORE_SLOT, bytes)
                }
            }
        }
    }

    // MARK: - Chat timelines

    suspend fun readTranscript(ref: SessionRef, profile: String): CachedTranscript? {
        if (!isEnabled) return null
        val owner = gatewayFor(ref.gatewayId)?.let(::chatCacheScope) ?: return null
        return withContext(io) {
            readSlot(chatSlot(ref.gatewayId, profile, ref.sessionId)) {
                ChatCacheCodec.decodeTranscript(owner, profile, ref, it)
            }
        }
    }

    /** The chat was just opened: it is now the most recent for [ChatCacheLimits.maxChats]. */
    fun noteOpened(ref: SessionRef, profile: String) {
        if (!isEnabled) return
        val key = ChatCacheIndex.Key(ref.gatewayId, profile, ref.sessionId)
        val now = clock()
        launchOnIo { keepWithinLimits(loadIndex().opened(key, now)) }
    }

    /** Writes the title and entries [snapshot] returns once the delay passes (`null`: not settled). */
    fun saveTranscript(ref: SessionRef, profile: String, snapshot: () -> Pair<String?, List<TimelineEntry>>?) {
        if (!isEnabled) return
        val key = ChatCacheIndex.Key(ref.gatewayId, profile, ref.sessionId)
        schedule(chatSlot(key), ref.gatewayId) {
            val owner = gatewayFor(ref.gatewayId)?.let(::chatCacheScope) ?: return@schedule
            val (title, entries) = snapshot() ?: return@schedule
            val now = clock()
            onIo {
                val bytes = ChatCacheCodec.encodeTranscript(
                    owner, profile, ref.sessionId, title, entries, now, limits.maxChatBytes,
                )
                if (bytes == null) {
                    forget(key)
                } else if (keepWithinLimits(loadIndex().stored(key, bytes.size.toLong(), now)) &&
                    index?.chats?.any { it.key == key } == true
                ) {
                    store.write(chatSlot(key), bytes)
                }
            }
        }
    }

    /** The chat was deleted or archived: its copy goes. */
    fun forgetSession(ref: SessionRef, profile: String) {
        if (!isEnabled) return
        val key = ChatCacheIndex.Key(ref.gatewayId, profile, ref.sessionId)
        pending.remove(chatSlot(key))?.job?.cancel()
        launchOnIo { forget(key) }
    }

    /**
     * A live list of [gatewayId] no longer has some chats: the copies [gone] names (by profile and
     * session) go at once, not only when reopened or evicted. Only chats the index holds are asked.
     */
    fun forgetMissing(gatewayId: String, gone: (profile: String, sessionId: String) -> Boolean) {
        if (!isEnabled) return
        launchOnIo {
            val current = loadIndex()
            val dropped = current.chats.filter { it.key.gatewayId == gatewayId && gone(it.key.profile, it.key.sessionId) }
            if (dropped.isEmpty()) return@launchOnIo
            dropped.forEach { store.delete(chatSlot(it.key)) }
            saveIndex(current.copy(chats = current.chats - dropped.toSet()))
        }
    }

    /**
     * Writes every list and chat still waiting out its delay now (the app left the screen), so a
     * process killed in the background keeps its last copy. Snapshots are taken on the model
     * dispatcher as always, the writes run on the IO lane, and the whole flush stops after
     * [timeoutMs]. `null` when nothing was waiting.
     */
    fun flush(timeoutMs: Long = FLUSH_TIMEOUT_MS): Job? {
        if (!isEnabled || pending.isEmpty()) return null
        val due = pending.values.toList()
        pending.clear()
        due.forEach { it.job.cancel() }
        return scope.launch { withTimeoutOrNull(timeoutMs) { due.forEach { write(it.work) } } }
    }

    /** The gateway was removed or now leads elsewhere: its list, chats and part of the layout go. */
    fun forgetGateway(gatewayId: String) {
        if (!isEnabled) return
        pending.entries.removeAll { (_, write) ->
            (write.gatewayId == gatewayId).also { if (it) write.job.cancel() }
        }
        launchOnIo {
            val current = loadIndex()
            current.chats.filter { it.key.gatewayId == gatewayId }.forEach { store.delete(chatSlot(it.key)) }
            store.delete(listSlot(gatewayId))
            val layout = store.read(LAYOUT_SLOT)?.let { ChatCacheCodec.layoutWithoutGateway(it, gatewayId) }
            if (layout == null) store.delete(LAYOUT_SLOT)
            if (saveIndex(current.withoutGateway(gatewayId).withLayout(layout?.size?.toLong() ?: 0)) && layout != null) {
                store.write(LAYOUT_SLOT, layout)
            }
        }
    }

    /** Deletes every list, chat and the key that sealed them; returns the bytes freed. */
    suspend fun clear(): Long {
        pending.values.forEach { it.job.cancel() }
        pending.clear()
        if (!isEnabled) return 0
        return withContext(io) {
            val freed = guarded(0L) { store.clear() }
            index = ChatCacheIndex()
            freed
        }
    }

    suspend fun sizeBytes(): Long {
        if (!isEnabled) return 0
        return withContext(io) { guarded(0L) { store.sizeBytes() } }
    }

    // MARK: - On the IO lane

    private fun loadIndex(): ChatCacheIndex {
        index?.let { return it }
        val loaded = store.read(INDEX_SLOT)?.let(ChatCacheCodec::decodeIndex) ?: ChatCacheIndex().also {
            // Without a readable index nothing on disk can be accounted for, kept within limits or
            // forgotten with its gateway.
            if (store.sizeBytes() > 0) store.clear()
        }
        index = loaded
        return loaded
    }

    private fun saveIndex(next: ChatCacheIndex): Boolean {
        val saved = store.write(INDEX_SLOT, ChatCacheCodec.encodeIndex(next))
        if (saved) index = next
        return saved
    }

    /** Deletes what [next] must drop, then saves it. */
    private fun keepWithinLimits(next: ChatCacheIndex): Boolean {
        val (kept, dropped) = next.evicting(limits)
        dropped.forEach { store.delete(chatSlot(it)) }
        return saveIndex(kept)
    }

    private fun forget(key: ChatCacheIndex.Key) {
        store.delete(chatSlot(key))
        val current = loadIndex()
        if (current.chats.any { it.key == key }) saveIndex(current.without(key))
    }

    private fun <T> readSlot(slot: String, decode: (ByteArray) -> T?): T? = guarded(null) {
        val bytes = store.read(slot) ?: return@guarded null
        decode(bytes) ?: run {
            store.delete(slot)
            null
        }
    }

    // MARK: - Scheduling

    private fun schedule(slot: String, gatewayId: String, delayMs: Long = limits.writeDelayMs, work: suspend () -> Unit) {
        pending.remove(slot)?.job?.cancel()
        lateinit var job: Job
        job = scope.launch(start = CoroutineStart.LAZY) {
            delay(delayMs)
            // Past its delay the write no longer waits: a flush must not run it a second time.
            if (pending[slot]?.job === job) pending.remove(slot)
            write(work)
        }
        pending[slot] = Pending(gatewayId, job, work)
        job.start()
    }

    private suspend fun write(work: suspend () -> Unit) {
        try {
            work()
        } catch (e: CancellationException) {
            throw e
        } catch (_: Throwable) {
            // A cache write that fails leaves the previous copy or none; never an error.
        }
    }

    private suspend fun onIo(block: () -> Unit) = withContext(io) { guarded(Unit, block) }

    private fun launchOnIo(block: () -> Unit) {
        scope.launch(io) { guarded(Unit, block) }
    }

    /** The cache never fails its caller: anything [block] throws reads as [fallback]. */
    private inline fun <T> guarded(fallback: T, block: () -> T): T = try {
        block()
    } catch (_: Throwable) {
        fallback
    }

    companion object {
        const val INDEX_SLOT = "index"

        /** Which tab, which sections open and where the Chats list was scrolled ([ChatListLayout]). */
        const val LAYOUT_SLOT = "layout"

        /** The chat that was on screen and each chat's unsent text ([ChatRestoreData]). */
        const val RESTORE_SLOT = "restore"

        /** How long a flush as the app leaves the screen may take. */
        const val FLUSH_TIMEOUT_MS = 2_000L

        fun listSlot(gatewayId: String): String = "list\u001F$gatewayId"

        fun chatSlot(gatewayId: String, profile: String, sessionId: String): String =
            "chat\u001F$gatewayId\u001F$profile\u001F$sessionId"

        internal fun chatSlot(key: ChatCacheIndex.Key): String = chatSlot(key.gatewayId, key.profile, key.sessionId)
    }
}
