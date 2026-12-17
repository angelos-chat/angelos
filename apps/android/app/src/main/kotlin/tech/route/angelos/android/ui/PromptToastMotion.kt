package tech.route.angelos.android.ui

import tech.route.angelos.android.core.promptToastMinimisedAfter
import tech.route.angelos.android.designsystem.generated.MonoTokens
import tech.route.angelos.android.model.ChatPromptNotice

internal const val PILL_TOOLBAR_CLEARANCE_PHONE_DP = 96f
internal const val PILL_TOOLBAR_CLEARANCE_WIDE_DP = 112f
internal const val PILL_FULL_WORDS_MIN_WIDTH_DP = 148f

/** Width and compactness for the centred minimised pill so Back and trailing toolbar icons stay clear. */
internal data class PillLayout(val maxWidthDp: Float, val compact: Boolean)

internal fun minimisedPillLayout(containerWidthDp: Float, isPhone: Boolean): PillLayout {
    val clearance = if (isPhone) PILL_TOOLBAR_CLEARANCE_PHONE_DP else PILL_TOOLBAR_CLEARANCE_WIDE_DP
    val available = (containerWidthDp - clearance * 2f).coerceIn(0f, MonoTokens.TOAST_MAX_WIDTH)
    return PillLayout(maxWidthDp = available, compact = available < PILL_FULL_WORDS_MIN_WIDTH_DP)
}

/**
 * The notice toast's motion (macOS `ToastMotion`, iOS `PromptToastState`): the last visible
 * snapshot survives dismissal so it can slide away, and only the live, fully entered notice opens.
 * A notice is known by its identity: a newer approval generation is a new one.
 */
internal data class PromptToastMotion(
    val snapshot: List<ChatPromptNotice> = emptyList(),
    val showing: Boolean = false,
    val moving: Boolean = false,
    val outgoing: ChatPromptNotice? = null,
    val minimised: Boolean = false,
    val expanding: Boolean = false,
    val preferMinimised: Boolean = false,
) {
    val active get() = snapshot.firstOrNull()?.takeIf { showing }

    fun sync(notices: List<ChatPromptNotice>, reduced: Boolean, preferMinimised: Boolean = false): PromptToastMotion {
        if (notices.isEmpty()) {
            return if (showing) copy(showing = false, moving = true, outgoing = null, expanding = false, preferMinimised = preferMinimised)
            else if (this.preferMinimised != preferMinimised) copy(preferMinimised = preferMinimised) else this
        }
        val enteredCompact = preferMinimised && !this.preferMinimised
        if (showing && notices == snapshot && !enteredCompact) {
            return when {
                reduced && outgoing != null -> copy(outgoing = null, preferMinimised = preferMinimised)
                this.preferMinimised != preferMinimised -> copy(preferMinimised = preferMinimised)
                else -> this
            }
        }
        val known = if (showing) snapshot.mapTo(hashSetOf()) { it.notice.identity } else emptySet()
        val newArrival = notices.any { it.notice.identity !in known }
        val count = notices.size.toUInt()
        val previous = if (newArrival) count - 1u else known.size.toUInt()
        val collapsed = when {
            !showing -> preferMinimised
            enteredCompact -> true
            preferMinimised -> minimised
            else -> promptToastMinimisedAfter(previous, count, minimised)
        }
        val old = when {
            reduced || collapsed -> null
            active?.notice?.identity == notices.first().notice.identity -> outgoing
            minimised -> null
            else -> active
        }
        return PromptToastMotion(
            snapshot = notices, showing = true, moving = moving || !showing, outgoing = old,
            minimised = collapsed, expanding = (expanding && !collapsed) || (showing && minimised && !collapsed),
            preferMinimised = preferMinimised,
        )
    }

    fun minimise() = if (showing) copy(minimised = true, expanding = false) else this
    fun expand() = if (showing && minimised) copy(minimised = false, expanding = true) else this
    fun moved() = if (showing) copy(moving = false) else PromptToastMotion(preferMinimised = preferMinimised)
    fun canOpen(notice: ChatPromptNotice) = !moving && !expanding && !minimised && outgoing == null && active == notice
    val lips get() = (snapshot.size - 1).coerceIn(0, 2)
}

/** A held activation key also has a final, non-repeating key-up. Swallow that release too. */
internal class PromptKeys(private val activationCodes: Set<Int>) {
    private val held = mutableSetOf<Int>()

    fun consume(code: Int, down: Boolean, repeats: Int): Boolean {
        if (code !in activationCodes) return false
        if (!down) return held.remove(code) || repeats > 0
        if (repeats == 0) held.remove(code) else held.add(code)
        return repeats > 0
    }
}
