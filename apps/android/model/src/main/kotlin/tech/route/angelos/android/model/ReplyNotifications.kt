package tech.route.angelos.android.model

import tech.route.angelos.android.core.SessionSummary

/**
 * A chat with something new to read, posted while the app is closed or the chat is off screen.
 * The gateway marks a chat unread when it has messages newer than its read watermark, for every
 * chat it lists: the app's own, a messaging platform's (Telegram) and a cron job's runs. So a reply
 * shows here whether or not this device has the chat open.
 */
data class ReplyNotification(
    val ref: SessionRef,
    val profile: String,
    /** The chat's title, or the messaging chat's name. */
    val title: String,
    /** Where it is: the gateway, and the platform's chat and topic for a messaging chat. */
    val subtitle: String?,
    val body: String,
    val sound: Boolean,
) {
    /** One notification per chat: a later reply in it replaces the one before. */
    val identifier: String get() = identifier(ref)

    companion object {
        fun identifier(ref: SessionRef): String = "reply:${ref.gatewayId}:${ref.sessionId}"
    }
}

/**
 * Decides which listed chats get a reply notification (`ChatController.noteReplies`). It remembers
 * each chat's read state, last activity and whether a turn ran, per gateway:
 *
 * - The first list a gateway sends after the process starts is only remembered: what was unread
 *   before the app was running is in the list's Needs you, not a burst of notifications.
 * - A chat notifies when it is unread, no turn runs in it (the reply has finished), and it is new
 *   since the last list: it was read, it was running, it was not listed (a cron run), or its last
 *   activity moved on.
 * - A chat that is read again is reported so its notification goes.
 *
 * The baseline stays across reconnects, so replies that landed while the socket was down notify
 * when it comes back. Main thread only.
 */
class ReplyWatcher {
    private data class Mark(val unread: Boolean, val running: Boolean, val updatedAt: ULong?)

    /** [platform] is the messaging platform's source (`telegram`) for a chat listed under one. */
    data class Row(val profile: String, val summary: SessionSummary, val platform: String? = null)

    data class Changes(val unread: List<Row>, val read: List<String>) {
        companion object {
            val None = Changes(emptyList(), emptyList())
        }
    }

    private val seen = HashMap<String, HashMap<String, Mark>>()

    fun observe(gatewayId: String, rows: List<Row>): Changes {
        val previous = seen[gatewayId]
        val next = HashMap<String, Mark>(rows.size)
        val unread = mutableListOf<Row>()
        val read = mutableListOf<String>()
        for (row in rows) {
            val summary = row.summary
            val mark = Mark(summary.unread, summary.running, summary.updatedAt)
            next[summary.sessionId] = mark
            if (previous == null) continue
            val before = previous[summary.sessionId]
            if (mark.unread && !mark.running) {
                val fresh = before == null || !before.unread || before.running ||
                    (mark.updatedAt != null && (before.updatedAt == null || mark.updatedAt > before.updatedAt))
                if (fresh) unread += row
            } else if (!mark.unread && before?.unread == true) {
                read += summary.sessionId
            }
        }
        // A list is one page per profile: a chat that dropped off it keeps its last mark.
        previous?.forEach { (id, mark) -> next.putIfAbsent(id, mark) }
        seen[gatewayId] = next
        return if (previous == null) Changes.None else Changes(unread, read)
    }

    fun forget(gatewayId: String) {
        seen.remove(gatewayId)
    }
}

/** Where a reply notification says the chat is: a messaging chat's platform, chat and topic, and its gateway. */
internal fun replySubtitle(row: ReplyWatcher.Row, gatewayName: String?): String? {
    val summary = row.summary
    val place = if (row.platform == null) {
        emptyList()
    } else {
        listOfNotNull(
            row.platform.replaceFirstChar { it.uppercase() },
            summary.chatName?.takeIf { it.isNotBlank() && it != summary.title },
            summary.threadName?.takeIf { it.isNotBlank() },
        )
    }
    return (place + listOfNotNull(gatewayName?.takeIf { it.isNotBlank() })).joinToString(" · ").takeIf { it.isNotEmpty() }
}
