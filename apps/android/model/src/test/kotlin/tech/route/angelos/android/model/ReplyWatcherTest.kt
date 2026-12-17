package tech.route.angelos.android.model

import tech.route.angelos.android.core.SessionSummary
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ReplyWatcherTest {
    private fun row(id: String, unread: Boolean, running: Boolean = false, updatedAt: ULong? = 10uL, platform: String? = null) =
        ReplyWatcher.Row(
            "default",
            SessionSummary(
                sessionId = id, profile = "default", title = id, updatedAt = updatedAt, startedAt = 1uL,
                messageCount = 2u, running = running, preview = null, model = null, source = platform,
                unread = unread,
            ),
            platform,
        )

    private fun ids(rows: List<ReplyWatcher.Row>) = rows.map { it.summary.sessionId }

    @Test
    fun theFirstListOnlySetsTheBaseline() {
        val watcher = ReplyWatcher()
        assertEquals(ReplyWatcher.Changes.None, watcher.observe("g1", listOf(row("a", unread = true), row("b", unread = false))))
    }

    @Test
    fun aChatNotifiesWhenItsReplyFinishesOnceUntilItMovesOn() {
        val watcher = ReplyWatcher()
        watcher.observe("g1", listOf(row("a", unread = false), row("b", unread = true)))
        // Running: not yet. The turn ends unread: now, once.
        assertTrue(watcher.observe("g1", listOf(row("a", unread = true, running = true, updatedAt = 11uL))).unread.isEmpty())
        assertEquals(listOf("a"), ids(watcher.observe("g1", listOf(row("a", unread = true, updatedAt = 12uL))).unread))
        assertTrue(watcher.observe("g1", listOf(row("a", unread = true, updatedAt = 12uL))).unread.isEmpty())
        // Still unread, but newer activity: again. An unread chat that was already unread at start: only when it moves on.
        assertEquals(listOf("a"), ids(watcher.observe("g1", listOf(row("a", unread = true, updatedAt = 13uL))).unread))
        assertTrue(watcher.observe("g1", listOf(row("b", unread = true))).unread.isEmpty())
        assertEquals(listOf("b"), ids(watcher.observe("g1", listOf(row("b", unread = true, updatedAt = 20uL))).unread))
    }

    @Test
    fun readChatsAreReportedAndNewChatsLikeCronRunsNotify() {
        val watcher = ReplyWatcher()
        watcher.observe("g1", listOf(row("a", unread = false)))
        assertEquals(listOf("a"), ids(watcher.observe("g1", listOf(row("a", unread = true, updatedAt = 11uL))).unread))
        val read = watcher.observe("g1", listOf(row("a", unread = false, updatedAt = 11uL), row("cron-run", unread = true, platform = null)))
        assertEquals(listOf("a"), read.read)
        assertEquals(listOf("cron-run"), ids(read.unread))
        // A chat that drops off the page keeps its mark: coming back unchanged is not new.
        watcher.observe("g1", emptyList())
        assertTrue(watcher.observe("g1", listOf(row("cron-run", unread = true))).unread.isEmpty())
        // Gateways are separate, and a forgotten gateway starts over with a baseline.
        assertEquals(ReplyWatcher.Changes.None, watcher.observe("g2", listOf(row("a", unread = true))))
        watcher.forget("g1")
        assertEquals(ReplyWatcher.Changes.None, watcher.observe("g1", listOf(row("z", unread = true))))
    }

    @Test
    fun theSubtitleNamesAMessagingChatsPlatformChatAndTopic() {
        val telegram = row("t", unread = true, platform = "telegram").let {
            it.copy(summary = it.summary.copy(title = "Release build", chatName = "Hermes HQ", threadName = "Builds"))
        }
        assertEquals("Telegram · Hermes HQ · Builds · Demo", replySubtitle(telegram, "Demo"))
        assertEquals("Demo", replySubtitle(row("a", unread = true), "Demo"))
        assertEquals(null, replySubtitle(row("a", unread = true), null))
    }
}
