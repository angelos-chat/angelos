package tech.route.angelos.android.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.designsystem.LocalReduceMotion
import tech.route.angelos.android.designsystem.Motion
import tech.route.angelos.android.designsystem.generated.MonoTokens
import tech.route.angelos.android.model.ApprovalRequest
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ClarifyRequest
import tech.route.angelos.android.model.Notice
import tech.route.angelos.android.model.SideTaskAnswer
import tech.route.angelos.android.model.TimelineEntry
import tech.route.angelos.android.model.ToolCall

// The thread's motion (spec §7.6, §7.7, §7.9): what arrives moving, how long Hermes thought, and
// which streamed text is still fading in. Each moves once, as it comes; nothing already shown
// moves again, and a history that loads or reloads never does.

/** How a row comes into the thread. */
internal enum class Arrival {
    /** The user's message, springing up out of the composer. */
    Sent,

    /** Hermes' work (a tool, a prompt, a notice) rising into place. */
    Rise,
}

/**
 * The rows appended to the open chat while it is shown. Only an append at the end counts (the
 * entries before stay the same, in order), and only a few at once: a history load, a reload or a
 * rewind replaces the list and moves nothing. A reply that streamed is not one: it was already on
 * screen. Each arrival is [take]n once, by the row that draws it; one no row took while it was
 * among the newest (a call joining a run already drawn) is dropped.
 */
internal class TimelineArrivals {
    private var seen: List<String>? = null
    private val pending = HashMap<String, Arrival>()

    fun update(entries: List<TimelineEntry>) {
        val ids = entries.map { it.id }
        val before = seen
        seen = ids
        val appended = before != null && ids.size > before.size && ids.size - before.size <= MAX_APPENDED &&
            ids.subList(0, before.size) == before
        if (appended) {
            for (entry in entries.subList(before!!.size, entries.size)) {
                arrivalOf(entry)?.let { pending[entry.id] = it }
            }
        }
        val newest = ids.takeLast(MAX_APPENDED).toSet()
        pending.keys.retainAll(newest)
    }

    fun take(entryId: String): Arrival? = pending.remove(entryId)

    private fun arrivalOf(entry: TimelineEntry): Arrival? = when (entry) {
        is ChatMessage -> if (entry.role == ChatMessage.Role.User) Arrival.Sent else null
        is ToolCall, is ApprovalRequest, is ClarifyRequest, is Notice, is SideTaskAnswer -> Arrival.Rise
    }

    private companion object {
        const val MAX_APPENDED = 3
    }
}

internal val LocalTimelineArrivals = staticCompositionLocalOf<TimelineArrivals?> { null }

/**
 * Moves a row in as it [arrive]s: [Arrival.Sent] from 36 dp below at 90 % on the bounce, growing
 * from its bottom trailing corner; [Arrival.Rise] from 10 dp below on the spring; both fading in.
 * When [fadeOnly] is true (e.g. self-improvement review line), only opacity fades in (<= 150 ms),
 * with no animation under Reduce Motion.
 */
@Composable
internal fun Modifier.arrive(arrival: Arrival?, fadeOnly: Boolean = false): Modifier {
    if (arrival == null) return this
    val reduce = LocalReduceMotion.current
    if (fadeOnly && reduce) return this
    val progress = remember { Animatable(0f) }
    LaunchedEffect(Unit) {
        progress.animateTo(
            1f,
            when {
                fadeOnly -> tween(durationMillis = 150, easing = FastOutSlowInEasing)
                reduce -> Motion.reducedFade()
                arrival == Arrival.Sent -> Motion.bounce()
                else -> Motion.spring()
            },
        )
    }
    val travel = with(LocalDensity.current) {
        (if (arrival == Arrival.Sent) MonoTokens.SEND_TRAVEL.dp else MonoTokens.RISE_TRAVEL.dp).toPx()
    }
    val origin = if (LocalLayoutDirection.current == LayoutDirection.Rtl) TransformOrigin(0f, 1f) else TransformOrigin(1f, 1f)
    return graphicsLayer {
        val p = progress.value
        alpha = p.coerceIn(0f, 1f)
        if (!reduce && !fadeOnly) {
            translationY = travel * (1f - p)
            if (arrival == Arrival.Sent) {
                transformOrigin = origin
                scaleX = 0.9f + 0.1f * p
                scaleY = scaleX
            }
        }
    }
}

/**
 * How long each reasoning shown live took, from when it appeared to when the reply began (the
 * gateway does not say), kept while the chat is open: "Thought for 4.2s". A reasoning loaded with
 * the history has none and stays "Thought".
 */
internal class ThoughtTimes {
    private val millis = HashMap<Long, Long>()

    private fun key(text: String) = (text.hashCode().toLong() shl 32) or text.length.toLong()

    fun record(text: String, durationMs: Long) {
        if (text.isNotEmpty()) millis[key(text)] = durationMs.coerceAtLeast(0)
    }

    fun of(text: String): Long? = millis[key(text)]
}

internal val LocalThoughtTimes = staticCompositionLocalOf<ThoughtTimes?> { null }

/**
 * One block of a streaming reply, as chunks of its shown text, each fading in over
 * [Motion.WORD_MS] from the frame it was first drawn in (spec §7.7). Text that was there when the
 * block came on screen is shown at once; text that a re-parse takes back simply goes.
 */
internal class StreamReveal(initialLength: Int, animateInitial: Boolean) {
    class Chunk(val start: Int, val end: Int) {
        /** The frame it was first drawn in; unset until then (so it starts hidden). */
        var since: Long = UNSET
    }

    private var length = initialLength
    val chunks = ArrayList<Chunk>()

    init {
        if (animateInitial && initialLength > 0) chunks += Chunk(0, initialLength)
    }

    /** The block's text is now [newLength] long. */
    fun update(newLength: Int) {
        if (newLength > length) {
            chunks += Chunk(length, newLength)
        } else if (newLength < length) {
            chunks.removeAll { it.start >= newLength }
        }
        length = newLength
    }

    /** At frame [time]: stamps new chunks, lets finished ones go; whether any still fades. */
    fun advance(time: Long): Boolean {
        for (chunk in chunks) if (chunk.since == UNSET) chunk.since = time
        chunks.removeAll { time - it.since >= Motion.WORD_MS }
        return chunks.isNotEmpty()
    }

    /** A chunk's opacity at frame [time], 0 to 1 on the smooth curve. */
    fun opacity(chunk: Chunk, time: Long): Float {
        if (chunk.since == UNSET) return 0f
        val t = ((time - chunk.since).toFloat() / Motion.WORD_MS).coerceIn(0f, 1f)
        return Motion.SmoothEasing.transform(t)
    }

    private companion object {
        const val UNSET = Long.MIN_VALUE
    }
}
