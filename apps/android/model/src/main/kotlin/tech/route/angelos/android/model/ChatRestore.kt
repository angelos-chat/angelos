package tech.route.angelos.android.model

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.launch

/**
 * What a cold start puts back: the chat that was on screen, and the unsent text of each chat's
 * composer, by gateway, profile and session. Text only: never attachments, files, a sudo or secret
 * value, or anything a prompt asked for or answered.
 */
data class ChatRestoreData(
    val focus: ChatCacheIndex.Key? = null,
    val drafts: Map<ChatCacheIndex.Key, String> = emptyMap(),
) {
    val isEmpty: Boolean get() = focus == null && drafts.isEmpty()

    fun capped(maxDrafts: Int): ChatRestoreData =
        if (drafts.size <= maxDrafts) this else copy(drafts = drafts.entries.take(maxDrafts).associate { it.toPair() })
}

/**
 * Keeps [ChatRestoreData] in the chat cache's sealed `restore` slot and puts it back on a cold
 * start. Android has one chat on screen at a time ([ChatController.selected]), so there are no tabs
 * to restore: the chat that was open opens again, and a chat's text comes back when it is opened.
 *
 * Nothing is written before the saved copy has been read: the read may be slow (a locked Keystore),
 * and what this run did meanwhile is newer than the copy, so the copy never replaces it. A chat is
 * opened again only once the app is on screen (a service that restarted the process must not open,
 * read or withdraw anything nobody sees) and only when nothing was opened or left since the start.
 * Any failure to read or write is the cache's miss, never the chat's.
 *
 * All of it runs on the model dispatcher.
 */
internal class ChatRestore(private val chat: ChatController) {
    /** The saved copy was read (or there is none to read); only then is anything written. */
    private var read = false

    /** The user opened or left a chat before the copy was read: the copy's focus is stale. */
    private var touched = false

    /** The app has been on screen and still is ([ChatController.setAppActive]); a process only a service started never is. */
    var screenShown = false
        private set

    /** The saved chat waiting for the app to be on screen; any navigation drops it. */
    private var focus: ChatCacheIndex.Key? = null
    private var focusRequested = false

    /** Saved text of chats this run has not opened yet; it still travels with every write. */
    private val waiting = LinkedHashMap<ChatCacheIndex.Key, String>()

    /** Chats that were open when their gateway was edited to lead elsewhere: not kept, they may be another server's. */
    private val unkept = mutableSetOf<SessionRef>()

    /** What the last change scheduled, so an unchanged state writes nothing. */
    private var written = ChatRestoreData()
    private var watching: Job? = null

    /** Reads the saved copy and puts back what this run has not already decided otherwise. */
    suspend fun restore() {
        val saved = chat.chatCache.readRestore()
        // The read may have taken long: what this run did meanwhile is newer than the copy.
        read = true
        val known = chat.gateways().mapTo(hashSetOf()) { it.id }
        saved?.drafts?.forEach { (key, text) -> if (key.gatewayId in known) waiting.putIfAbsent(key, text) }
        if (!touched) focus = saved?.focus?.takeIf { it.gatewayId in known }
        written = saved ?: ChatRestoreData()
        adoptWaiting()
        applyFocus()
        watch()
        changed()
    }

    fun screenChanged(active: Boolean) {
        screenShown = active
        if (active) applyFocus()
    }

    /** A chat was opened or left: the user chose where to be, whatever the copy says. */
    fun navigated() {
        touched = true
        focus = null
    }

    /** [gatewayId] was removed ([removed]) or now leads elsewhere: its chats and text are not these. */
    fun gatewayLeft(gatewayId: String, removed: Boolean) {
        waiting.keys.removeAll { it.gatewayId == gatewayId }
        if (focus?.gatewayId == gatewayId) focus = null
        if (removed) {
            unkept.removeAll { it.gatewayId == gatewayId }
        } else {
            unkept += chat.sessions.value.keys.filter { it.gatewayId == gatewayId }
        }
        changed()
    }

    fun chatClosed(ref: SessionRef) {
        waiting.keys.removeAll { it.gatewayId == ref.gatewayId && it.sessionId == ref.sessionId }
        unkept -= ref
        changed()
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    private fun watch() {
        if (watching != null) return
        // Any chat opened or closed, any draft edited, any chat shown or left.
        val drafts = chat._sessions.flatMapLatest { open ->
            if (open.isEmpty()) flowOf(Unit) else combine(open.values.map { it.draft }) { }
        }
        watching = chat.scope.launch { merge(drafts, chat._selected.map { }).collect { changed() } }
    }

    private fun changed() {
        adoptWaiting()
        if (!read) return
        val now = snapshot()
        if (now == written) return
        // Text that went (sent, cleared, discarded) is written at once: a kill right after must not bring it back.
        val removed = written.drafts.keys.any { it !in now.drafts }
        written = now
        chat.chatCache.saveRestore(immediate = removed) { if (read) snapshot() else null }
    }

    private fun snapshot(): ChatRestoreData {
        val selected = chat._selected.value?.takeIf { it.ref !in unkept && !it.isBotPlaceholder }
        val drafts = LinkedHashMap<ChatCacheIndex.Key, String>()
        fun add(session: ChatSession) {
            val text = session.draft.value
            if (text.isNotBlank()) drafts.putIfAbsent(key(session), text)
        }
        selected?.let(::add)
        chat.sessions.value.values.reversed().filter { it.ref !in unkept }.forEach(::add)
        for ((key, text) in waiting) drafts.putIfAbsent(key, text)
        return ChatRestoreData(selected?.let(::key) ?: focus, drafts)
    }

    /** A chat opened since the copy was read takes its saved text, unless its composer was touched first. */
    private fun adoptWaiting() {
        if (waiting.isEmpty()) return
        for (session in chat.sessions.value.values) {
            val text = waiting.remove(key(session)) ?: continue
            if (session.draftRevision == 0L && session.draft.value.isEmpty()) session.editDraft(text)
        }
    }

    private fun applyFocus() {
        val key = focus ?: return
        if (!read || !screenShown || focusRequested) return
        focusRequested = true
        val ref = SessionRef(key.gatewayId, key.sessionId)
        chat.onModel { chat.openSessionInternal(key.gatewayId, key.sessionId, key.profile, chat.sidebarRow(ref)?.title) }
    }

    private fun key(session: ChatSession) = ChatCacheIndex.Key(session.ref.gatewayId, session.profile, session.ref.sessionId)
}
