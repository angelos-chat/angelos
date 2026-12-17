package tech.route.angelos.android.model

import tech.route.angelos.android.core.P2pPairingInput
import tech.route.angelos.android.core.P2pPairingInputException
import tech.route.angelos.android.core.parseP2pPairLink
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** Where a P2P pairing input entered the app (D3). */
enum class P2pPairingSource {
    Paste,
    Scan,
    Image,
    ExternalLink,
}

/**
 * Result held in memory by [P2pPairingInbox] after `PairLinkActivity` parses an external
 * `hermes-p2p://pair` deep link.
 *
 * `toString()` is explicitly redacted so no bearer invite secret can ever leak via string
 * interpolation, diagnostics, or logs.
 */
sealed interface P2pPairingInboxItem {
    data class Valid(val input: P2pPairingInput) : P2pPairingInboxItem {
        override fun toString(): String =
            "P2pPairingInboxItem.Valid(inviteId=${input.preview.inviteId}, fromLink=${input.fromLink}, secret=<redacted>)"
    }

    /** Fixed, static error text from core (never echoes the incoming URI or bearer secret). */
    data class Invalid(val message: String) : P2pPairingInboxItem {
        override fun toString(): String = "P2pPairingInboxItem.Invalid(message=$message)"
    }
}

/**
 * In-memory, single-slot, expiring one-shot handoff between the exported `PairLinkActivity`
 * trampoline and `MainActivity` (D8).
 *
 * Security invariants:
 * - Held strictly in process memory (never serialized to intents, bundles, preferences, or disk).
 * - Exposes only an opaque monotonic [pendingToken] (`Long?`) on its [StateFlow]; no secret or
 *   URI ever enters Compose state streams or Intent extras.
 * - Expires entries after [ttlMs] (~10 minutes) using a monotonic clock so wall-clock jumps
 *   cannot extend or prematurely invalidate a handoff.
 * - Consumed at most once and cleared immediately on [consume].
 * - Deduplicates rapid repeat deliveries of the same invite (`inviteId` + `serverFingerprint`)
 *   while an unexpired slot is still waiting.
 * - Never calls `destroy()` on [P2pPairingInput] so copies sharing a `P2pInviteSecret` handle
 *   remain valid until garbage-collected and zeroized by Rust's UniFFI cleaner.
 */
class P2pPairingInbox(
    private val ttlMs: Long = DEFAULT_TTL_MS,
    private val clockMs: () -> Long = { System.nanoTime() / 1_000_000L },
) {
    private data class Slot(
        val token: Long,
        val item: P2pPairingInboxItem,
        val receivedAtMs: Long,
    )

    private val lock = Any()
    private var nextSequence = 0L
    private var slot: Slot? = null

    private val _pendingToken = MutableStateFlow<Long?>(null)

    /** Opaque monotonic token signalling that an unconsumed inbox item is waiting (`null` when empty). */
    val pendingToken: StateFlow<Long?> = _pendingToken.asStateFlow()

    /**
     * Parses [rawLink] via [parseP2pPairLink] and places the resulting [P2pPairingInboxItem.Valid]
     * or fixed-message [P2pPairingInboxItem.Invalid] into the single-slot inbox.
     *
     * Never logs or echoes [rawLink].
     */
    fun submitExternalLink(
        rawLink: String,
        parser: (String) -> P2pPairingInput = ::parseP2pPairLink,
        fallbackErrorMessage: String = DEFAULT_INVALID_LINK_MESSAGE,
    ): Long {
        val item = try {
            P2pPairingInboxItem.Valid(parser(rawLink))
        } catch (e: P2pPairingInputException) {
            P2pPairingInboxItem.Invalid(formatUserError(e))
        } catch (_: Throwable) {
            // Never echo unexpected exception details that might quote input; map to a fixed string.
            P2pPairingInboxItem.Invalid(fallbackErrorMessage)
        }
        return put(item)
    }

    /** Places [item] into the single-slot inbox, replacing any expired or older pending entry. */
    fun put(item: P2pPairingInboxItem): Long = synchronized(lock) {
        val now = clockMs()
        evictIfExpiredLocked(now)
        val existing = slot
        if (existing != null && existing.item is P2pPairingInboxItem.Valid && item is P2pPairingInboxItem.Valid) {
            val a = existing.item.input.preview
            val b = item.input.preview
            if (a.inviteId == b.inviteId && a.serverFingerprint == b.serverFingerprint) {
                return existing.token
            }
        }
        val token = ++nextSequence
        slot = Slot(token = token, item = item, receivedAtMs = now)
        _pendingToken.value = token
        token
    }

    /**
     * Atomically consumes and clears the pending item (one-shot).
     *
     * Returns `null` if the inbox is empty, if [expectedToken] does not match the current slot,
     * or if the slot has expired (clearing the expired slot in that case).
     */
    fun consume(expectedToken: Long? = null): P2pPairingInboxItem? = synchronized(lock) {
        val current = slot ?: return null
        if (expectedToken != null && current.token != expectedToken) {
            return null
        }
        val now = clockMs()
        slot = null
        _pendingToken.value = null
        if (now - current.receivedAtMs >= ttlMs) {
            return null
        }
        current.item
    }

    /** Clears any pending item immediately without returning it. */
    fun clear() = synchronized(lock) {
        slot = null
        _pendingToken.value = null
    }

    /** True when an unexpired item is currently waiting in the inbox. */
    fun hasUnexpiredPending(): Boolean = synchronized(lock) {
        evictIfExpiredLocked(clockMs())
        slot != null
    }

    private fun evictIfExpiredLocked(nowMs: Long) {
        val current = slot ?: return
        if (nowMs - current.receivedAtMs >= ttlMs) {
            slot = null
            _pendingToken.value = null
        }
    }

    override fun toString(): String = "P2pPairingInbox(hasPending=${_pendingToken.value != null})"

    companion object {
        /** 10-minute default expiry matching invite TTL and D8. */
        const val DEFAULT_TTL_MS: Long = 10L * 60L * 1_000L
        const val DEFAULT_INVALID_LINK_MESSAGE: String = "Invalid P2P pairing link."
    }
}
