package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.widthIn
import tech.route.angelos.android.model.BotRules
import tech.route.angelos.android.core.BotRowStatus
import tech.route.angelos.android.core.turnPhase
import tech.route.angelos.android.core.TurnPhase
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R
import tech.route.angelos.android.core.DurationStyle
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.latestReasoningLine
import tech.route.angelos.android.designsystem.ShimmerText
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.id

internal fun ownerBot(gateway: String = "", profile: String? = null, roster: List<tech.route.angelos.android.core.ProfileSummary>? = null): RosterBot {
    val name = profile?.takeIf { it.isNotBlank() } ?: "default"
    return RosterBot(gatewayId = gateway, gatewayName = "",
        profile = roster?.firstOrNull { it.name == name } ?: BotRules.titled(name, ""))
}

internal val LocalTurnError = compositionLocalOf { false }
internal val LocalTurnWaiting = compositionLocalOf { false }

@Composable
internal fun AssistantRow(
    opensTurn: Boolean,
    turnRunning: Boolean,
    modifier: Modifier = Modifier,
    thinkingSince: Long? = null,
    statusLine: String? = null,
    content: @Composable () -> Unit,
) {
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        if (opensTurn) {
            val owner = LocalBotAttribution.current
            val bot = owner?.bot ?: remember { ownerBot() }
            val waiting = LocalTurnWaiting.current
            val phase = remember(turnRunning, waiting, thinkingSince) { turnPhase(turnRunning, waiting, thinkingSince == null) }
            Row(Modifier.fillMaxWidth().testTag("turn-header"), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                BotMark(bot, 22.dp, Modifier.testTag("turn-bot-mark-${bot.id}"),
                    BotRowStatus(working = phase == TurnPhase.LOADING || phase == TurnPhase.STREAMING,
                        needsYou = phase == TurnPhase.WAITING, error = LocalTurnError.current))
                Text(owner?.displayName ?: "Hermes", Modifier.widthIn(max = if (phase == TurnPhase.LOADING) 100.dp else 168.dp),
                    color = AngelosTheme.colors.muted, style = thoughtLabelStyle(), maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (phase == TurnPhase.WAITING) Text("· Waiting for you", style = thoughtLabelStyle(), color = AngelosTheme.colors.muted)
                if (phase == TurnPhase.LOADING && thinkingSince != null) ThinkingRow(thinkingSince, statusLine, Modifier.weight(1f))
            }
        }
        content()
    }
}

@Composable
internal fun ThinkingRow(sinceMs: Long, statusLine: String?, modifier: Modifier = Modifier) {
    val colors = AngelosTheme.colors
    val thinking = stringResource(R.string.chat_thinking)
    Row(
        modifier
            .heightIn(min = 22.dp)
            .semantics(mergeDescendants = true) {
                contentDescription = thinking
                liveRegion = LiveRegionMode.Polite
            }
            .testTag("thinking-row"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        ShimmerText(thinking, base = colors.muted, highlight = colors.text, style = thoughtLabelStyle())
        LiveDuration(sinceMs, DurationStyle.TENTHS, colors.muted, textStyle = thoughtLabelStyle())
        if (!statusLine.isNullOrBlank()) {
            Text(
                statusLine.trim(), Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Normal),
                color = colors.faint, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun thoughtLabelStyle() = MaterialTheme.typography.labelLarge

/**
 * Reasoning, folded unless the reader opens it. While it streams the row shows only its latest
 * line instead of opening: an open block would grow as the reasoning came in and shrink when the
 * reply began, moving the chat. [startedAtMs]: when the turn began thinking, so "Thinking" keeps
 * counting from the row before it.
 */
@Composable
internal fun ReasoningBlock(text: String, streaming: Boolean, modifier: Modifier = Modifier, startedAtMs: Long? = null) {
    var expanded by rememberSaveable { mutableStateOf(false) }
    // Timed from when it began to when the reply began; kept for the finished message.
    val times = LocalThoughtTimes.current
    val shownAt = remember { startedAtMs ?: System.currentTimeMillis() }
    val wasStreaming = remember { booleanArrayOf(streaming) }
    if (wasStreaming[0] && !streaming) {
        wasStreaming[0] = false
        times?.record(text, System.currentTimeMillis() - shownAt)
    }
    ReasoningDisclosure(
        text, streaming, expanded, { expanded = !expanded }, modifier.testTag("reasoning"),
        thinkingSinceMs = shownAt, thoughtForMs = if (streaming) null else times?.of(text),
    )
}

/**
 * A quiet "Thought" row (README §2 Reasoning); also a step between a run's calls, [inset] from the
 * card's edge. Open, the reasoning hangs off a 2 dp ACCENT_LINE bar at the leading edge, MUTED, with
 * no fill, so it reads neither as a quote nor as a card.
 */
@Composable
internal fun ReasoningDisclosure(
    text: String,
    streaming: Boolean,
    expanded: Boolean,
    onToggle: () -> Unit,
    modifier: Modifier = Modifier,
    inset: Dp = 0.dp,
    /** While [streaming]: when it began, for the elapsed seconds beside "Thinking". */
    thinkingSinceMs: Long? = null,
    /** Once done: how long it took, when known ("Thought for 4.2s"). */
    thoughtForMs: Long? = null,
) {
    val colors = AngelosTheme.colors
    val openState = stringResource(if (expanded) R.string.chat_section_expanded else R.string.chat_section_collapsed)
    val label = thoughtLabelStyle()
    Column(modifier.fillMaxWidth()) {
        Row(
            Modifier
                .padding(horizontal = inset)
                .heightIn(min = 48.dp)
                .clip(RoundedCornerShape(8.dp))
                .clickable(onClick = onToggle)
                .semantics { stateDescription = openState },
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (streaming) {
                // A light sweeping across "Thinking" (spec §7.6), and the seconds so far.
                ShimmerText(stringResource(R.string.chat_thinking), base = colors.muted, highlight = colors.text, style = label)
                thinkingSinceMs?.let { LiveDuration(it, DurationStyle.TENTHS, colors.muted, textStyle = label) }
            } else {
                Text(
                    thoughtForMs?.let { stringResource(R.string.chat_thought_for, finishedDuration(it / 1000.0)) }
                        ?: stringResource(R.string.chat_thought),
                    style = label.copy(fontFeatureSettings = "tnum"),
                    color = colors.muted,
                    maxLines = 1,
                )
            }
            Chevron(expanded, size = 16.dp, tint = colors.muted)
            if (streaming && !expanded) {
                val latest = remember(text) { latestReasoningLine(text) }
                Text(
                    latest, Modifier.weight(1f, fill = false).testTag("reasoning-latest"),
                    style = label.copy(fontWeight = FontWeight.Normal),
                    color = colors.faint,
                    maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
            }
        }
        if (expanded) {
            val bar = colors.accentLine
            val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
            SelectionContainer(
                Modifier
                    .padding(start = inset + 12.dp, end = inset, top = 4.dp, bottom = 6.dp)
                    .drawBehind {
                        val x = if (rtl) size.width + 12.dp.toPx() - 1.dp.toPx() else -12.dp.toPx() + 1.dp.toPx()
                        drawLine(bar, Offset(x, 0f), Offset(x, size.height), 2.dp.toPx())
                    }
                    .testTag("reasoning-text"),
            ) {
                Text(text, style = MaterialTheme.typography.bodyMedium, color = colors.muted)
            }
        }
    }
}

/** Points along the reading direction when closed and down when open; turns on the spring. */
@Composable
internal fun Chevron(
    expanded: Boolean,
    modifier: Modifier = Modifier,
    size: Dp = 20.dp,
    tint: Color = AngelosTheme.colors.muted,
) {
    val closed = if (LocalLayoutDirection.current == LayoutDirection.Rtl) 90f else -90f
    val angle by animateFloatAsState(if (expanded) 0f else closed, turnSpec(), label = "chevron")
    Icon(Icons.Filled.KeyboardArrowDown, null, modifier.size(size).rotate(angle), tint = tint)
}

internal data class BotAttribution(
    val bot: RosterBot,
    val displayName: String,
    val error: Boolean = false,
)

internal val LocalBotAttribution = compositionLocalOf<BotAttribution?> { null }
