package tech.route.angelos.android.model

import tech.route.angelos.android.core.SharePayload
import java.io.File
import java.util.UUID
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * One pending share handed from [ShareTargetActivity] to [MainActivity] in process memory.
 *
 * Files are already copied into [stagingDir] (under `cacheDir/share-inbox/<id>/`) before the
 * trampoline finishes, so no external `content://` URI or permission grant is retained.
 */
data class PendingShare(
    val id: String = UUID.randomUUID().toString(),
    val payload: SharePayload,
    val stagedFiles: Map<String, LocalChatAttachment> = emptyMap(),
    val stagingDir: File? = null,
    val createdAtMs: Long = 0L,
    val openingBot: Boolean = false,
    val openError: String? = null,
) {
    /** Deletes the staged files if ownership was not transferred to a chat composer. */
    fun discardFiles() {
        stagedFiles.values.forEach { runCatching { it.file.delete() } }
        stagingDir?.let { runCatching { it.deleteRecursively() } }
    }
}

/**
 * In-memory, single-slot handoff between the exported `ShareTargetActivity` trampoline and
 * `MainActivity`. Mirrors [P2pPairingInbox] so no external URIs or share payloads ever enter
 * `MainActivity`'s task record or Recents.
 */
class ShareInbox(
    private val ttlMs: Long = DEFAULT_TTL_MS,
    private val clockMs: () -> Long = { System.nanoTime() / 1_000_000L },
) {
    private val lock = Any()
    private val _pending = MutableStateFlow<PendingShare?>(null)
    val pending: StateFlow<PendingShare?> = _pending.asStateFlow()

    /** Replaces any previous pending share (discarding its unconsumed cached files). */
    fun submit(share: PendingShare) {
        val stamped = if (share.createdAtMs > 0L) share else share.copy(createdAtMs = clockMs())
        val previous = synchronized(lock) {
            val old = _pending.value
            _pending.value = stamped
            old
        }
        previous?.discardFiles()
    }

    /**
     * Takes the pending share matching [id] without deleting its files (ownership transfers to the
     * target chat's composer). Returns `null` if already consumed, replaced, or expired (discarding
     * expired files).
     */
    fun consume(id: String): PendingShare? {
        var expired: PendingShare? = null
        val result = synchronized(lock) {
            val current = _pending.value ?: return@synchronized null
            if (isExpired(current, clockMs())) {
                _pending.value = null
                expired = current
                return@synchronized null
            }
            if (current.id != id) return@synchronized null
            _pending.value = null
            current
        }
        expired?.discardFiles()
        return result
    }

    /** Hide the picker while opening, retaining ownership until the draft is ready. */
    fun beginBotOpen(id: String): Boolean = synchronized(lock) {
        val current = _pending.value ?: return false
        if (current.id != id || current.openingBot) return false
        _pending.value = current.copy(openingBot = true, openError = null)
        true
    }

    fun retryBotOpen(id: String, openError: String = "Couldn’t open the bot chat. Your share is saved. Select the bot to retry.") = synchronized(lock) {
        val current = _pending.value ?: return@synchronized
        if (current.id == id) {
            _pending.value = current.copy(
                openingBot = false,
                openError = openError,
            )
        }
    }

    /** Evicts and discards the pending share if it has exceeded [ttlMs]. */
    fun evictIfExpired() {
        val expired = synchronized(lock) {
            val current = _pending.value ?: return
            if (!isExpired(current, clockMs())) return
            _pending.value = null
            current
        }
        expired.discardFiles()
    }

    /** Clears the pending share (if [id] is null or matches) and deletes its cached files. */
    fun discard(id: String? = null) {
        val removed = synchronized(lock) {
            val current = _pending.value ?: return
            if (id != null && current.id != id) return
            _pending.value = null
            current
        }
        removed.discardFiles()
    }

    private fun isExpired(share: PendingShare, nowMs: Long): Boolean =
        nowMs - share.createdAtMs >= ttlMs

    companion object {
        /** 24-hour default TTL matching `ShareTargetActivity.clearStaleInbox`. */
        const val DEFAULT_TTL_MS: Long = 24L * 60L * 60L * 1_000L
    }
}
