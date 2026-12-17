package tech.route.angelos.android.model

import tech.route.angelos.android.core.BotAppearance
import tech.route.angelos.android.core.BotRingKind
import tech.route.angelos.android.core.BotRowStatus
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.botRowIsHot
import tech.route.angelos.android.core.botRowRingKind
import tech.route.angelos.android.core.isStockDefaultBot

// Which bots the row shows (`visibleBotRowBots`), whether it shows (`shouldShowBotRow`), a ball's
// ring and the bot-mark colours (`botMarkPalette`) are the shared core's (`core/src/design`).

/** Which ring the ball wears: needs you, then open (the core's rule). */
val BotRowStatus.ringKind: BotRingKind get() = botRowRingKind(this)

/** Whether the bot's name is highlighted (TEXT + medium weight): working, unread or needs you. */
val BotRowStatus.isHot: Boolean get() = botRowIsHot(this)

/** Gateway-qualified item model for a bot in the horizontally scrolling row. */
data class BotRowItem(
    val id: String,
    val gatewayId: String,
    val profileName: String,
    val displayName: String,
    val status: BotRowStatus,
    val appearance: BotAppearance,
    val isStockDefault: Boolean,
    val hasAvatar: Boolean,
    val bot: RosterBot,
)

/** The row's items for [visibleBots] (`visibleBotRowBots`), in their order. */
fun buildBotRowItems(
    visibleBots: List<RosterBot>,
    displayNameFor: (RosterBot) -> String = { BotRules.displayName(it, remote = false) },
    statusFor: (RosterBot) -> BotRowStatus = { BotRowStatus() },
): List<BotRowItem> = visibleBots.map { bot ->
    BotRowItem(
        id = bot.id,
        gatewayId = bot.gatewayId,
        profileName = bot.name,
        displayName = displayNameFor(bot),
        status = statusFor(bot),
        appearance = BotRules.appearance(bot),
        isStockDefault = isStockDefaultBot(bot),
        hasAvatar = bot.profile.hasAvatar,
        bot = bot,
    )
}

/** Computes live [BotRowStatus] for [bot] from [botsState], selection, and [attention] without guessing missing signals. */
fun botRowStatusFor(
    bot: RosterBot,
    botsState: BotsState,
    selectedBotId: String?,
    openSessionRef: SessionRef?,
    attention: Map<SessionRef, ChatAttention>,
): BotRowStatus {
    val canonicalAttention = attention.entries.mapNotNull { (ref, value) ->
        if (ref.gatewayId == bot.gatewayId && (ref.sessionId in bot.canonicalIds || botsState.chats[ref] == bot.id)) {
            value
        } else {
            null
        }
    }
    val working = bot.id in botsState.busy ||
        bot.id in botsState.opening ||
        canonicalAttention.any { it.running }
    val unread = bot.id in botsState.unread ||
        canonicalAttention.any { it.unread }
    val needsYou = canonicalAttention.any { it.waiting }
    val open = selectedBotId == bot.id ||
        (openSessionRef != null && openSessionRef.gatewayId == bot.gatewayId &&
            (openSessionRef.sessionId in bot.canonicalIds || botsState.chats[openSessionRef] == bot.id))
    return BotRowStatus(
        open = open, working = working, unread = unread, needsYou = needsYou,
        error = canonicalAttention.any { it.error }, activityMs = bot.activityMs.toLong(),
    )
}
