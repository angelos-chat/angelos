package tech.route.angelos.android.model

import tech.route.angelos.android.core.TimelineFollowEvent
import tech.route.angelos.android.core.TimelineFollowState
import tech.route.angelos.android.core.timelineFollow

/**
 * Whether new text pulls the thread down, and whether rows arrived while it did not (core rule R5,
 * `timelineFollow`; `ChatView.swift:20-27`, `76cce1f`, `7a4633f`). The user scrolling up, by any
 * amount, lets go; only the user scrolling back to the end, the scroll-to-bottom button (or the "New
 * messages" pill) or the user's own message takes it up again. New rows never move a reader who
 * scrolled up: they mark the rows unseen, which turns the button into the pill.
 */
object TimelineFollow {
    /** [towardEarlier]: the user's scroll moved the thread back; [atEnd]: it left the end in view. */
    fun afterUserScroll(state: TimelineFollowState, towardEarlier: Boolean, atEnd: Boolean): TimelineFollowState =
        timelineFollow(state, TimelineFollowEvent.ReaderScrolled(towardEarlier, atEnd))

    /** The user's own message, or the button: back to the end. */
    fun ownMessageAdded(state: TimelineFollowState): TimelineFollowState =
        timelineFollow(state, TimelineFollowEvent.OwnMessageAdded)

    fun jumpedToLatest(state: TimelineFollowState): TimelineFollowState =
        timelineFollow(state, TimelineFollowEvent.JumpedToLatest)

    /** Rows were added (streamed text growing in a row is not a new row). */
    fun rowsAdded(state: TimelineFollowState): TimelineFollowState =
        timelineFollow(state, TimelineFollowEvent.RowsAdded)
}
