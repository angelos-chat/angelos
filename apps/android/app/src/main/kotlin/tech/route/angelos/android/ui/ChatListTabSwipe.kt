package tech.route.angelos.android.ui

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.systemGestures
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.max

/** How far a finger goes across to move the tab: more than a tap's wobble, less than a thumb's reach. */
private val SWIPE_DISTANCE = 64.dp

/** How much further across than up or down a swipe goes: 2 to 1, about 27° off level. */
private const val HORIZONTAL_BIAS = 2f

/**
 * A swipe across this content asks for the next tab ([onSwipe] with `1`) or the previous one (`-1`);
 * whoever owns the tabs takes or refuses it (the ends do not wrap round). The tab row stays the way
 * to choose a tab: this is only a shortcut, and there is none while [enabled] is not.
 *
 * It keeps out of the way of what is under the finger:
 * - Only a gesture that goes further across than up or down is taken, decided once, at the first
 *   move past the touch slop. A vertical drag is the list's from the start.
 * - Once taken, the finger's events are consumed, so a row under it is not tapped on lifting.
 * - Whatever consumes the drag first keeps it: a list scrolling, a row of chips. If something does
 *   later, the swipe is dropped.
 * - A gesture that starts in the strip the system keeps for its back gesture is the system's.
 *
 * The tab moves with the finger as the layout reads: right to left is the next tab in Ltr.
 */
@Composable
internal fun Modifier.tabSwipe(enabled: Boolean, onSwipe: (step: Int) -> Unit): Modifier {
    val direction = LocalLayoutDirection.current
    val edges = WindowInsets.systemGestures
    val swiped by rememberUpdatedState(onSwipe)
    if (!enabled) return this
    return pointerInput(direction) {
        val distance = SWIPE_DISTANCE.toPx()
        awaitEachGesture {
            // A child that takes presses (a row, a chip) consumes the down: it may still be a swipe.
            val down = awaitFirstDown(requireUnconsumed = false)
            if (down.position.x < edges.getLeft(this, direction) || down.position.x > size.width - edges.getRight(this, direction)) {
                return@awaitEachGesture
            }
            var travel = Offset.Zero
            var claimed = false
            while (true) {
                val change = awaitPointerEvent().changes.singleOrNull() ?: return@awaitEachGesture
                if (change.id != down.id || change.isConsumed) return@awaitEachGesture
                travel += change.positionChange()
                if (!claimed && max(abs(travel.x), abs(travel.y)) >= viewConfiguration.touchSlop) {
                    if (abs(travel.x) < HORIZONTAL_BIAS * abs(travel.y)) return@awaitEachGesture
                    claimed = true
                }
                if (claimed) change.consume()
                if (!change.pressed) {
                    if (claimed && abs(travel.x) >= distance && abs(travel.x) >= HORIZONTAL_BIAS * abs(travel.y)) {
                        val next = if (direction == LayoutDirection.Ltr) travel.x < 0 else travel.x > 0
                        swiped(if (next) 1 else -1)
                    }
                    return@awaitEachGesture
                }
            }
        }
    }
}
