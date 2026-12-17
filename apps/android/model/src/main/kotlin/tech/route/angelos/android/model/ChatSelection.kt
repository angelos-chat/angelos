package tech.route.angelos.android.model

import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.update

// The Chats list's multi-select: Select chats, tick, Archive. Android's own (macOS archives one chat
// at a time). There is no bulk delete: Archive can be undone from Archived Chats, Delete cannot.

/**
 * A chat as the list selects it: its gateway, its profile and its session. The same session id on
 * another gateway or in another profile is another chat, so a tick never reaches the wrong one.
 */
data class SelectedChat(val gatewayId: String, val profile: String, val sessionId: String)

val SessionTarget.selectionKey: SelectedChat get() = SelectedChat(ref.gatewayId, profile, ref.sessionId)

/**
 * What the Chats list's multi-select holds while it is on. Each tick is the full [SessionTarget],
 * taken when the row was ticked: an action reads these, never a position in a list that may have
 * refreshed, scrolled or moved to another gateway since.
 */
data class ChatSelection(
    /** The ticked chats, in the order they were ticked. */
    val chats: List<SessionTarget> = emptyList(),
    /** Archive is on its way: nothing can be sent again, ticked, unticked or cancelled meanwhile. */
    val archiving: Boolean = false,
    /** Why the chats that are still ticked were not archived the last time, by chat. */
    val failures: Map<SelectedChat, String> = emptyMap(),
) {
    val count: Int get() = chats.size

    fun has(target: SessionTarget): Boolean = chats.any { it.selectionKey == target.selectionKey }
}

/** How a batch went: the chats the gateway archived, and those it did not, each with its reason. */
data class ChatArchiveOutcome(
    val archived: List<SessionTarget> = emptyList(),
    val failed: List<Pair<SessionTarget, String>> = emptyList(),
)

/**
 * The chats the Chats tab lists on [gatewayIds] (the connected gateways it is showing): pinned and
 * recent, each as the target its row would act on. Selection is bounded to these, and
 * only on that tab: Projects and Telegram list other things, and Scheduled runs are not chats to
 * archive in bulk.
 */
fun ChatController.selectableChats(view: ChatListView, gatewayIds: Collection<String>): List<SessionTarget> {
    if (view.tab != ChatListTab.Chats) return emptyList()
    return gatewayIds.flatMap { gatewayId ->
        val list = view.gateways[gatewayId] ?: return@flatMap emptyList()
        val rows = list.profiles.flatMap { it.pinnedSessions + it.sessions }
        rows.map { target(SessionRef(gatewayId, it.sessionId), it.profile, it.title) }
    }
}

/** Select chats: the list shows its checkboxes. Nothing is ticked yet. */
fun ChatController.startChatSelection() {
    _chatSelection.update { it ?: ChatSelection() }
}

/** Tick or untick [target]; ignored outside selection mode and while Archive is on its way. */
fun ChatController.toggleChatSelection(target: SessionTarget) {
    _chatSelection.update { selection ->
        if (selection == null || selection.archiving) return@update selection
        val key = target.selectionKey
        if (selection.has(target)) {
            selection.copy(chats = selection.chats.filterNot { it.selectionKey == key }, failures = selection.failures - key)
        } else {
            selection.copy(chats = selection.chats + target)
        }
    }
}

/** Cancel (or Back): leave selection mode, writing nothing. Ignored while Archive is on its way. */
fun ChatController.cancelChatSelection() {
    _chatSelection.update { if (it?.archiving == true) it else null }
}

/**
 * Keep only the ticked chats that [available] still lists: a refresh, another tab or another
 * gateway's list leaves some rows off the screen, and a chat that is not there is not selected. The
 * mode itself stays on, with whatever remains.
 */
fun ChatController.pruneChatSelection(available: Collection<SessionTarget>) {
    val keys = available.mapTo(HashSet()) { it.selectionKey }
    _chatSelection.update { selection ->
        if (selection == null) return@update null
        val kept = selection.chats.filter { it.selectionKey in keys }
        if (kept.size == selection.chats.size) {
            selection
        } else {
            val keptKeys = kept.mapTo(HashSet()) { it.selectionKey }
            selection.copy(chats = kept, failures = selection.failures.filterKeys { it in keptKeys })
        }
    }
}

/**
 * Archive the ticked chats, one request each through the one-chat path ([ChatController.archiveOnGateway]),
 * each to the gateway and profile it was ticked on. The batch is what was ticked when this was
 * called: ticks, a scope change or a refresh afterwards cannot add to it or redirect it. A chat the
 * gateway refuses stays ticked, with its reason, to be tried again; the others leave the list. When
 * every chat went the mode ends. One list refresh per gateway follows, however many chats it held.
 */
suspend fun ChatController.archiveSelectedChats(): ChatArchiveOutcome {
    var batch = emptyList<SessionTarget>()
    _chatSelection.update { selection ->
        if (selection == null || selection.archiving || selection.chats.isEmpty()) {
            batch = emptyList()
            return@update selection
        }
        batch = selection.chats
        selection.copy(archiving = true, failures = emptyMap())
    }
    if (batch.isEmpty()) return ChatArchiveOutcome()

    val archived = mutableListOf<SessionTarget>()
    val failed = mutableListOf<Pair<SessionTarget, String>>()
    var finished = false
    try {
        for (target in batch) {
            val reason = archiveOnGateway(target, archived = true)
            if (reason == null) archived += target else failed += target to reason
        }
        finished = true
    } finally {
        val done = archived.mapTo(HashSet()) { it.selectionKey }
        val reasons = failed.associate { (target, reason) -> target.selectionKey to reason }
        _chatSelection.update { selection ->
            if (selection == null) return@update null
            // Every chat went: selection mode is over. Otherwise what is left stays ticked, with why.
            if (finished && failed.isEmpty()) return@update null
            val left = selection.chats.filterNot { it.selectionKey in done }
            val leftKeys = left.mapTo(HashSet()) { it.selectionKey }
            selection.copy(archiving = false, chats = left, failures = reasons.filterKeys { it in leftKeys })
        }
    }
    reportArchive(batch.size, archived, failed)
    batch.map { it.ref.gatewayId }.distinct().forEach(::scheduleSidebarRefresh)
    return ChatArchiveOutcome(archived, failed)
}

fun ChatController.launchArchiveSelectedChats(): Job = onModel { archiveSelectedChats() }

/** One message for the whole batch, true to how it went: all of it, some of it, or none. */
private fun ChatController.reportArchive(
    total: Int,
    archived: List<SessionTarget>,
    failed: List<Pair<SessionTarget, String>>,
) {
    if (failed.isEmpty()) {
        _lastError.value = null
        _lastNotice.value = if (archived.size == 1) "Archived “${archived[0].title}”." else "Archived ${archived.size} chats."
        return
    }
    val (first, reason) = failed.first()
    _lastNotice.value = null
    _lastError.value = when {
        archived.isEmpty() && failed.size == 1 -> "Could not archive “${first.title}”: $reason"
        archived.isEmpty() -> "Could not archive ${failed.size} chats: $reason"
        failed.size == 1 -> "Archived ${archived.size} of $total chats. “${first.title}” could not be archived: $reason"
        else -> "Archived ${archived.size} of $total chats. ${failed.size} could not be archived and stay selected: $reason"
    }
}
