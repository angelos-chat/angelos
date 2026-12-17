package tech.route.angelos.android.model

/**
 * [live] with the ids its entries had in [previous] (the cached copy, or what the chat showed before
 * a reload), so the timeline keeps its rows, keys and scroll position when the live history lands.
 * Live always wins: the content and the order are [live]'s, and an entry only [previous] has is
 * gone. An entry that did not change stays [previous]'s own object, so its row skips.
 *
 * History gives every message a new random id on each load, so a message is matched by its gateway
 * row id, and one without (sent from here, or streamed) by role and text, in order; notices and side
 * answers by their text. Tool calls, approvals and questions carry the gateway's own ids already.
 */
internal fun adoptingIds(previous: List<TimelineEntry>, live: List<TimelineEntry>): List<TimelineEntry> {
    if (previous.isEmpty() || live.isEmpty()) return live
    val byRow = HashMap<Pair<ChatMessage.Role, Long>, ChatMessage>()
    val byText = HashMap<TextKey, ArrayDeque<TimelineEntry>>()
    val byId = HashMap<String, TimelineEntry>()
    fun pool(key: TextKey, entry: TimelineEntry) = byText.getOrPut(key) { ArrayDeque() }.addLast(entry)
    for (entry in previous) {
        when (entry) {
            is ChatMessage -> {
                val row = entry.rowId
                if (row != null) byRow.putIfAbsent(entry.role to row, entry) else pool(entry.textKey, entry)
            }
            is Notice -> pool(entry.textKey, entry)
            is SideTaskAnswer -> pool(entry.textKey, entry)
            else -> byId.putIfAbsent(entry.id, entry)
        }
    }
    val adopted = live.map { entry ->
        val match = when (entry) {
            is ChatMessage -> entry.rowId?.let { byRow.remove(entry.role to it) }
                ?: byText[entry.textKey]?.removeFirstOrNull()
            is Notice -> byText[entry.textKey]?.removeFirstOrNull()
            is SideTaskAnswer -> byText[entry.textKey]?.removeFirstOrNull()
            else -> byId[entry.id]
        }
        if (match == null) {
            entry
        } else {
            val renamed = entry.withId(match.id)
            if (renamed == match) match else renamed
        }
    }
    // The timeline keys rows by id: never hand it a repeated one.
    return if (adopted.mapTo(HashSet()) { it.id }.size == adopted.size) adopted else live
}

private data class TextKey(val tag: Char, val kind: Any, val text: String)

private val ChatMessage.textKey get() = TextKey('m', role, text)
private val Notice.textKey get() = TextKey('n', kind, text)
private val SideTaskAnswer.textKey get() = TextKey('s', taskId, text)

private fun TimelineEntry.withId(id: String): TimelineEntry = when {
    this.id == id -> this
    this is ChatMessage -> copy(id = id)
    this is Notice -> copy(id = id)
    this is SideTaskAnswer -> copy(id = id)
    else -> this
}
