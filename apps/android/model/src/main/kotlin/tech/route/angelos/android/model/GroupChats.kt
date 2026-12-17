package tech.route.angelos.android.model

import tech.route.angelos.android.core.BotRelayStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GroupAttachment
import tech.route.angelos.android.core.GroupCapabilities
import tech.route.angelos.android.core.GroupDraft
import tech.route.angelos.android.core.GroupEvent
import tech.route.angelos.android.core.GroupMember
import tech.route.angelos.android.core.GroupMemberPick
import tech.route.angelos.android.core.GroupPendingAction
import tech.route.angelos.android.core.GroupPendingSend
import tech.route.angelos.android.core.GroupRoom
import tech.route.angelos.android.core.GroupRoomState
import tech.route.angelos.android.core.GroupSendOutcome
import tech.route.angelos.android.core.GroupsMode
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.groupDefaultName
import tech.route.angelos.android.core.groupDropSendIfMatching
import java.net.URLConnection
import java.util.Base64
import kotlin.coroutines.cancellation.CancellationException
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Test seam for the top-level UniFFI `groupDropSendIfMatching` helper, mirroring
 * `GatewayClient.groupDropSendIfMatching` on iOS.
 */
internal interface GroupSendDropper {
    fun groupDropSendIfMatching(
        gatewayId: String,
        profile: String?,
        roomId: String,
        expectedEventId: String,
    ): Boolean
}

/**
 * A group chat this app shows: its home gateway and room id (`HermesAppModel+Groups.swift:7-14`).
 * Rooms are read under the gateway socket's own home profile (`profile = null`).
 */
data class GroupRoomRef(val gatewayId: String, val roomId: String) {
    val id: String get() = "$gatewayId::$roomId"
}

/** One room in the Bots destination's Group Chats section (`HermesAppModel+Groups.swift:16-22`). */
data class GroupRoomListing(
    val gatewayName: String,
    val room: GroupRoom,
    val ref: GroupRoomRef,
) {
    val id: String get() = ref.id
}

/** "Replying to …": the message's thread, and the member it is addressed to. */
data class GroupReply(
    val name: String,
    val quote: String,
    val thread: String?,
    val handle: String?,
)

/** A file picked for the next message. */
class GroupFile(val name: String, val data: ByteArray, val mime: String? = null)

/** What an open room shows (`HermesAppModel+Groups.swift:32-71`, desktop `canonical-group-workspace.tsx`). */
data class GroupRoomScreen(
    val state: GroupRoomState? = null,
    val events: List<GroupEvent> = emptyList(),
    val readError: String? = null,
    val error: String? = null,
    val draft: String = "",
    val reply: GroupReply? = null,
    val attachments: List<GroupAttachment> = emptyList(),
    val uploading: Boolean = false,
    /** The room's unconfirmed send: the composer is locked and Send reads Retry. */
    val pending: GroupPendingSend? = null,
    /** [pending] was found on open (it needs an explicit Retry). */
    val restoredPending: Boolean = false,
    /** Whether the room has already completed its first-open journal restore in this run. */
    val hasOpened: Boolean = false,
    /**
     * Event id of a handed-back send currently sitting in the composer. Cleared and atomically
     * dropped from the journal via `groupDropSendIfMatching` as soon as the user edits the text,
     * changes attachments, or changes the reply target.
     */
    val handedBackEventId: String? = null,
    val sendHint: String? = null,
    val busy: Boolean = false,
    val stopping: Boolean = false,
    val stopNotice: Boolean = false,
    val detailsOpen: Boolean = false,
    /** Peer member id → why it has not joined (this run only). */
    val unjoined: Map<String, String> = emptyMap(),
    val rejoining: Set<String> = emptySet(),
) {
    val driver get() = state?.driver
    val members: List<GroupMember> get() = state?.room?.members.orEmpty()
    val working: Boolean get() = driver?.working == true

    fun member(id: String?): GroupMember? = id?.let { target -> members.firstOrNull { it.memberId == target } }

    /** No typing while a send is in flight or unconfirmed. */
    val composerLocked: Boolean get() = busy || pending != null

    val canSend: Boolean
        get() = !busy && !stopping && !uploading && driver != null &&
            (pending != null || draft.isNotBlank() || attachments.isNotEmpty())
}

/** The group chats the model keeps (`HermesAppModel+Groups.swift:74-89`). */
data class GroupsState(
    val rooms: Map<String, LoadState<List<GroupRoom>>> = emptyMap(),
    val caps: Map<String, GroupCapabilities> = emptyMap(),
    /** The room shown in the Bots destination instead of the roster. */
    val open: GroupRoomRef? = null,
    val screens: Map<GroupRoomRef, GroupRoomScreen> = emptyMap(),
    /** The New Group Chat sheet is up. */
    val creating: Boolean = false,
    val createError: String? = null,
    val createBusy: Boolean = false,
    /** The bot-to-bot relay across gateways is on (stored; off by default). */
    val relayEnabled: Boolean = false,
    val relayStatus: BotRelayStatus? = null,
)

/** Bookkeeping the views never read (`HermesAppModel+Groups.swift:92-104`). */
class GroupTasks {
    internal var poll: Job? = null
    internal val listRefresh = mutableMapOf<String, Job>()
    /** The last `groups.changed` broadcast ids seen (one frame reaches every open socket). */
    internal val seenBroadcasts = ArrayDeque<String>()
    /** Rooms with a send on the wire, and the ones a Stop pressed meanwhile must cover. */
    internal val sending = mutableSetOf<GroupRoomRef>()
    internal val stopCovers = mutableSetOf<GroupRoomRef>()
    /** Per-room ownership generation; cleared on gateway forget or disband so late awaits drop. */
    internal val screenGenerations = mutableMapOf<GroupRoomRef, Int>()
    internal var generationCounter: Int = 0
    /** `ROOM_POLL_MS` and `ROOM_BACKSTOP_MS` (tests shorten them). */
    var pollIntervalMs: Long = 2_000L
    var backstopIntervalMs: Long = 15_000L
    internal val lastListReadMs = mutableMapOf<String, Long>()
}

/**
 * Batch 7: group chats the gateway runs, their peers, and the bot relay switch
 * (`HermesAppModel+Groups.swift`). The core owns cursors, the send journal, Stop ids and peers
 * (`core/src/groups.rs`, `relay.rs`); this keeps what the Bots destination shows.
 */
class GroupChats internal constructor(private val chat: ChatController) {
    private val client get() = chat.client
    private val _state = MutableStateFlow(GroupsState())
    val state: StateFlow<GroupsState> = _state.asStateFlow()
    val tasks = GroupTasks()

    // MARK: - The list

    /** Rooms on the listed, connected gateways, newest change first. */
    val listings: List<GroupRoomListing>
        get() {
            val s = _state.value
            return chat.listedGateways.filter { chat.isConnected(it.id) }.flatMap { gateway ->
                s.rooms[gateway.id]?.value.orEmpty().map {
                    GroupRoomListing(gateway.name, it, GroupRoomRef(gateway.id, it.roomId))
                }
            }.sortedByDescending { it.room.updatedAt }
        }

    /** Gateways that run group chats themselves. */
    val hosts: List<GatewayConfig>
        get() = chat.listedGateways.filter { chat.isConnected(it.id) && _state.value.caps[it.id]?.mode == GroupsMode.CANONICAL }

    private fun hasGateway(gatewayId: String): Boolean =
        chat.gateways().any { it.id == gatewayId }

    private fun screenGeneration(ref: GroupRoomRef): Int =
        tasks.screenGenerations.getOrPut(ref) { ++tasks.generationCounter }

    private fun roomStillOwned(ref: GroupRoomRef, generation: Int): Boolean =
        hasGateway(ref.gatewayId) && tasks.screenGenerations[ref] == generation

    private fun readStillValid(ref: GroupRoomRef, generation: Int?): Boolean =
        hasGateway(ref.gatewayId) && (generation == null || tasks.screenGenerations[ref] == generation)

    private fun dropHandedBackSend(ref: GroupRoomRef) {
        val expectedEventId = _state.value.screens[ref]?.handedBackEventId ?: return
        updateScreen(ref) { it.copy(handedBackEventId = null) }
        chat.scope.launch(chat.ioDispatcher) {
            runCatching {
                when (val c = client) {
                    is GroupSendDropper -> c.groupDropSendIfMatching(ref.gatewayId, null, ref.roomId, expectedEventId)
                    is HermesClient -> groupDropSendIfMatching(c, ref.gatewayId, null, ref.roomId, expectedEventId)
                    else -> Unit
                }
            }
        }
    }

    suspend fun refreshRooms(gatewayId: String) {
        if (!chat.isConnected(gatewayId)) return
        tasks.lastListReadMs[gatewayId] = System.currentTimeMillis()
        try {
            val caps = client.groupCapabilities(gatewayId, null)
            if (!hasGateway(gatewayId)) return
            _state.update { it.copy(caps = it.caps + (gatewayId to caps)) }
            if (caps.mode == GroupsMode.UNSUPPORTED) {
                _state.update { it.copy(rooms = it.rooms + (gatewayId to LoadState.Loaded(emptyList()))) }
                return
            }
            val rooms = client.groupRooms(gatewayId, null)
            if (!hasGateway(gatewayId)) return
            _state.update { it.copy(rooms = it.rooms + (gatewayId to LoadState.Loaded(rooms))) }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!hasGateway(gatewayId)) return
            if (_state.value.rooms[gatewayId]?.value == null) {
                _state.update { it.copy(rooms = it.rooms + (gatewayId to LoadState.Failed(e.chatMessage()))) }
            }
        }
    }

    suspend fun refreshAllRooms() {
        for (gateway in chat.gateways()) {
            if (chat.isConnected(gateway.id)) refreshRooms(gateway.id)
        }
    }

    fun launchRefreshAllRooms(): Job = chat.onModel { refreshAllRooms() }

    /** Bursts of changes: one list read after a short pause. */
    fun scheduleListRefresh(gatewayId: String, afterMs: Long = 400L) {
        tasks.listRefresh.remove(gatewayId)?.cancel()
        tasks.listRefresh[gatewayId] = chat.onModel {
            delay(afterMs)
            refreshRooms(gatewayId)
        }
    }

    /** The Bots poll: the room lists at most every 10 s (`groups.changed` moves them sooner). */
    suspend fun listPollTick() {
        val now = System.currentTimeMillis()
        for (gateway in chat.gateways()) {
            if (!chat.isConnected(gateway.id)) continue
            val since = tasks.lastListReadMs[gateway.id]?.let { now - it } ?: Long.MAX_VALUE
            if (since >= 10_000L) refreshRooms(gateway.id)
        }
    }

    internal fun forget(gatewayId: String) {
        tasks.listRefresh.remove(gatewayId)?.cancel()
        tasks.lastListReadMs.remove(gatewayId)
        tasks.sending.removeAll { it.gatewayId == gatewayId }
        tasks.stopCovers.removeAll { it.gatewayId == gatewayId }
        tasks.screenGenerations.keys.removeAll { it.gatewayId == gatewayId }
        if (_state.value.open?.gatewayId == gatewayId) closeRoom()
        _state.update { s ->
            s.copy(
                rooms = s.rooms - gatewayId,
                caps = s.caps - gatewayId,
                screens = s.screens.filterKeys { it.gatewayId != gatewayId },
            )
        }
    }

    /**
     * `groups.changed`: re-read the open room when the push names it (or names none: something
     * process-wide moved), and the list once the burst settles. A copy of a broadcast already
     * read is skipped.
     */
    internal fun changed(gatewayId: String, payloadJson: String) {
        val broadcast = BROADCAST_ID.find(payloadJson)?.groupValues?.get(1).orEmpty()
        if (broadcast.isNotEmpty()) {
            if (broadcast in tasks.seenBroadcasts) return
            tasks.seenBroadcasts.addLast(broadcast)
            if (tasks.seenBroadcasts.size > 64) tasks.seenBroadcasts.removeFirst()
        }
        val rooms = ROOM_IDS.find(payloadJson)?.groupValues?.get(1)?.let { list ->
            JSON_STRING.findAll(list).map { it.groupValues[1] }.toList()
        }
        val open = _state.value.open
        if (open != null && open.gatewayId == gatewayId && (rooms == null || open.roomId in rooms)) {
            chat.onModel { readRoom(open) }
        }
        scheduleListRefresh(gatewayId)
    }

    // MARK: - Opening and reading

    fun screen(ref: GroupRoomRef): GroupRoomScreen = _state.value.screens[ref] ?: GroupRoomScreen()

    private fun updateScreen(ref: GroupRoomRef, change: (GroupRoomScreen) -> GroupRoomScreen) {
        _state.update { s -> s.copy(screens = s.screens + (ref to change(s.screens[ref] ?: GroupRoomScreen()))) }
    }

    fun name(ref: GroupRoomRef): String =
        _state.value.screens[ref]?.state?.room?.name
            ?: _state.value.rooms[ref.gatewayId]?.value?.firstOrNull { it.roomId == ref.roomId }?.name
            ?: "Group Chat"

    /** Show a room: restore an unconfirmed send on first open, read it from the start, then poll. */
    suspend fun openRoom(ref: GroupRoomRef) {
        if (!hasGateway(ref.gatewayId)) return
        val gen = screenGeneration(ref)
        _state.update { it.copy(open = ref) }
        val firstOpen = !screen(ref).hasOpened
        val pending = if (firstOpen) {
            withContext(chat.ioDispatcher) { client.groupPendingSend(ref.gatewayId, null, ref.roomId) }
        } else {
            null
        }
        if (!roomStillOwned(ref, gen)) return
        updateScreen(ref) { screen ->
            var next = screen.copy(error = null, hasOpened = true)
            if (!screen.hasOpened && pending != null) {
                next = next.copy(draft = pending.text, attachments = pending.attachments)
                next = if (pending.handedBack) {
                    next.copy(pending = null, restoredPending = false, handedBackEventId = pending.eventId)
                } else {
                    next.copy(pending = pending, restoredPending = true, handedBackEventId = null)
                }
            }
            next
        }
        readRoom(ref, fresh = true)
        if (!roomStillOwned(ref, gen) || _state.value.open != ref) return
        startPoll()
        val state = _state.value.screens[ref]?.state
        if (state != null && state.peers.isNotEmpty()) {
            chat.onModel {
                if (roomStillOwned(ref, gen)) {
                    client.groupRenewPeers(ref.gatewayId, null, ref.roomId, state)
                }
            }
        }
    }

    fun launchOpenRoom(ref: GroupRoomRef): Job = chat.onModel { openRoom(ref) }

    fun closeRoom() {
        _state.update { it.copy(open = null) }
        tasks.poll?.cancel()
        tasks.poll = null
    }

    suspend fun readRoom(ref: GroupRoomRef, fresh: Boolean = false) {
        if (!hasGateway(ref.gatewayId)) return
        val gen = tasks.screenGenerations[ref]
        try {
            val read = client.groupRead(ref.gatewayId, null, ref.roomId, fresh)
            if (!readStillValid(ref, gen)) return
            updateScreen(ref) { screen ->
                var next = screen.copy(
                    events = if (read.replaced) read.events else screen.events + read.events,
                    state = read.state,
                    readError = null,
                )
                // The Stop notice stays while anything still waits on Retry or Discard.
                val driver = read.state.driver
                if (driver != null && !driver.working && (driver.counts["stopping"] ?: 0L) == 0L && driver.pendingActions.isEmpty()) {
                    next = next.copy(stopNotice = false)
                }
                next
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!readStillValid(ref, gen)) return
            updateScreen(ref) { it.copy(readError = e.chatMessage()) }
        }
    }

    fun launchReadRoom(ref: GroupRoomRef): Job = chat.onModel { readRoom(ref) }

    /**
     * One poll for the shown room: every 2 s, or every 15 s once the gateway says it pushes
     * `groups.changed` for the room (a failed read goes back to 2 s).
     */
    fun startPoll() {
        tasks.poll?.cancel()
        tasks.poll = chat.onModel {
            while (coroutineContext.isActive) {
                val open = _state.value.open ?: return@onModel
                val screen = screen(open)
                val pushes = screen.state?.changeEvents == true && screen.readError == null
                delay(if (pushes) tasks.backstopIntervalMs else tasks.pollIntervalMs)
                if (_state.value.open != open) return@onModel
                readRoom(open)
            }
        }
    }

    val isPolling: Boolean get() = tasks.poll?.isActive == true

    fun toggleDetails(ref: GroupRoomRef) = updateScreen(ref) { it.copy(detailsOpen = !it.detailsOpen) }

    // MARK: - Composing

    fun setDraft(text: String) {
        val ref = _state.value.open ?: return
        val current = screen(ref)
        if (current.composerLocked) return
        val changed = text != current.draft
        updateScreen(ref) { screen ->
            if (screen.composerLocked) screen else screen.copy(draft = text, sendHint = null)
        }
        if (changed) dropHandedBackSend(ref)
    }

    /** Reply: continue that message's thread, addressed to the member who wrote it. */
    fun replyTo(event: GroupEvent) {
        val ref = _state.value.open ?: return
        val locked = screen(ref).composerLocked
        updateScreen(ref) { screen ->
            val member = screen.member(event.memberId)
            val name = member?.let(::memberName) ?: if (event.own) "You" else event.actorDisplayName ?: event.actorId
            val quote = event.text.split("\n").map { it.trim() }.firstOrNull { it.isNotEmpty() }.orEmpty()
            var next = screen.copy(reply = GroupReply(name, quote, event.threadId, member?.handle))
            val handle = member?.handle
            if (handle != null && !screen.composerLocked) {
                val tag = "@$handle"
                if (!screen.draft.trim().startsWith(tag)) next = next.copy(draft = "$tag ${screen.draft}")
            }
            next
        }
        if (!locked) dropHandedBackSend(ref)
    }

    fun cancelReply() {
        val ref = _state.value.open ?: return
        val current = screen(ref)
        val hadReply = current.reply != null
        updateScreen(ref) { it.copy(reply = null) }
        if (hadReply && !current.composerLocked) dropHandedBackSend(ref)
    }

    /**
     * Send the draft, or Retry the room's unconfirmed send exactly as it was. A peer's grant is
     * renewed first when due. A Stop pressed while this is on the wire stops again behind it.
     */
    suspend fun send() {
        val ref = _state.value.open ?: return
        if (!hasGateway(ref.gatewayId)) return
        val gen = screenGeneration(ref)
        val screen = screen(ref)
        if (!screen.canSend || ref in tasks.sending) return
        tasks.sending += ref
        updateScreen(ref) { it.copy(busy = true, error = null, sendHint = null, stopNotice = false) }
        val state = screen.state
        var mayHavePosted = true
        try {
            if (state != null && state.peers.isNotEmpty()) {
                client.groupRenewPeers(ref.gatewayId, null, ref.roomId, state)
                if (!roomStillOwned(ref, gen)) return
            }
            val draft = GroupDraft(screen.draft, screen.reply?.thread, screen.attachments)
            try {
                val outcome = client.groupSend(ref.gatewayId, null, ref.roomId, draft)
                if (!roomStillOwned(ref, gen)) return
                when (outcome) {
                    is GroupSendOutcome.Sent -> updateScreen(ref) {
                        it.copy(
                            draft = "",
                            attachments = emptyList(),
                            reply = null,
                            pending = null,
                            restoredPending = false,
                            handedBackEventId = null,
                        )
                    }
                    is GroupSendOutcome.HandedBack -> {
                        mayHavePosted = false
                        val hint = if (ref in tasks.stopCovers) "Stopped before sending. Your message is still here." else outcome.message
                        updateScreen(ref) {
                            it.copy(
                                pending = null,
                                restoredPending = false,
                                handedBackEventId = outcome.pending.eventId,
                                draft = outcome.pending.text,
                                attachments = outcome.pending.attachments,
                                sendHint = hint,
                            )
                        }
                    }
                    is GroupSendOutcome.Kept -> updateScreen(ref) {
                        it.copy(
                            pending = outcome.pending,
                            restoredPending = false,
                            handedBackEventId = null,
                            draft = outcome.pending.text,
                            attachments = outcome.pending.attachments,
                            sendHint = outcome.message,
                        )
                    }
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (!roomStillOwned(ref, gen)) return
                updateScreen(ref) { it.copy(error = e.chatMessage()) }
            }
        } finally {
            if (roomStillOwned(ref, gen)) {
                tasks.sending -= ref
                updateScreen(ref) { it.copy(busy = false) }
            }
        }
        if (tasks.stopCovers.remove(ref) && mayHavePosted) {
            runCatching { client.groupStop(ref.gatewayId, null, ref.roomId, true, true) }
                .onFailure { if (it is CancellationException) throw it }
        }
        if (!roomStillOwned(ref, gen)) return
        readRoom(ref)
    }

    fun launchSend(): Job = chat.onModel { send() }

    /** Stop the room's work (`groups.stop`); available while a send is in flight, which it covers. */
    suspend fun stop() {
        val ref = _state.value.open ?: return
        if (!hasGateway(ref.gatewayId)) return
        val gen = screenGeneration(ref)
        if (screen(ref).stopping) return
        if (ref in tasks.sending) tasks.stopCovers += ref
        updateScreen(ref) { it.copy(stopping = true, error = null) }
        try {
            client.groupStop(ref.gatewayId, null, ref.roomId, false, screen(ref).working)
            if (!roomStillOwned(ref, gen)) return
            updateScreen(ref) { it.copy(stopNotice = true) }
            readRoom(ref)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!roomStillOwned(ref, gen)) return
            updateScreen(ref) { it.copy(error = e.chatMessage()) }
        } finally {
            if (roomStillOwned(ref, gen)) {
                updateScreen(ref) { it.copy(stopping = false) }
            }
        }
    }

    fun launchStop(): Job = chat.onModel { stop() }

    /** One room write with the busy state and a re-read after it. */
    private suspend fun write(ref: GroupRoomRef, block: suspend () -> Unit): Boolean {
        if (!hasGateway(ref.gatewayId) || screen(ref).busy) return false
        val gen = screenGeneration(ref)
        updateScreen(ref) { it.copy(busy = true, error = null) }
        var ok = true
        try {
            block()
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            ok = false
            if (!roomStillOwned(ref, gen)) return false
            updateScreen(ref) { it.copy(error = e.chatMessage()) }
        } finally {
            if (roomStillOwned(ref, gen)) {
                updateScreen(ref) { it.copy(busy = false) }
            }
        }
        if (!roomStillOwned(ref, gen)) return false
        readRoom(ref)
        return ok
    }

    suspend fun act(action: GroupPendingAction, choice: String? = null) {
        val ref = _state.value.open ?: return
        val name = screen(ref).member(action.memberId)?.let(::memberName) ?: action.memberId
        write(ref) { client.groupAct(ref.gatewayId, null, ref.roomId, action, choice, name) }
    }

    fun launchAct(action: GroupPendingAction, choice: String? = null): Job = chat.onModel { act(action, choice) }

    suspend fun continueDiscussion(discussionEventId: String) {
        val ref = _state.value.open ?: return
        write(ref) { client.groupContinue(ref.gatewayId, null, ref.roomId, discussionEventId) }
    }

    fun launchContinue(discussionEventId: String): Job = chat.onModel { continueDiscussion(discussionEventId) }

    suspend fun rename(name: String) {
        val ref = _state.value.open ?: return
        write(ref) { client.groupRename(ref.gatewayId, null, ref.roomId, name) }
        scheduleListRefresh(ref.gatewayId)
    }

    suspend fun saveContext(purpose: String, notes: String, routing: String?, leadMemberId: String?): Boolean {
        val ref = _state.value.open ?: return false
        return write(ref) { client.groupSetContext(ref.gatewayId, null, ref.roomId, purpose, notes, routing, leadMemberId) }
    }

    /** End a room. It closes and leaves the list only once its tombstone confirms it ended. */
    suspend fun disband(ref: GroupRoomRef): String? {
        val name = name(ref)
        try {
            client.groupDisband(ref.gatewayId, null, ref.roomId)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            return e.chatMessage()
        }
        if (_state.value.open == ref) closeRoom()
        tasks.sending -= ref
        tasks.stopCovers -= ref
        tasks.screenGenerations -= ref
        if (!hasGateway(ref.gatewayId)) return null
        _state.update { s ->
            val rooms = s.rooms[ref.gatewayId]
            s.copy(
                screens = s.screens - ref,
                rooms = if (rooms is LoadState.Loaded) {
                    s.rooms + (ref.gatewayId to LoadState.Loaded(rooms.value.filter { it.roomId != ref.roomId }))
                } else {
                    s.rooms
                },
            )
        }
        chat.postNotice("Ended “$name”.")
        scheduleListRefresh(ref.gatewayId)
        return null
    }

    /** Retry seating a peer member that has not joined (or whose access ended). */
    suspend fun rejoinPeer(memberId: String) {
        val ref = _state.value.open ?: return
        if (!hasGateway(ref.gatewayId)) return
        val gen = screenGeneration(ref)
        updateScreen(ref) { it.copy(rejoining = it.rejoining + memberId) }
        try {
            client.groupRejoinPeer(ref.gatewayId, null, ref.roomId, memberId)
            if (!roomStillOwned(ref, gen)) return
            updateScreen(ref) { it.copy(unjoined = it.unjoined - memberId) }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!roomStillOwned(ref, gen)) return
            updateScreen(ref) { it.copy(unjoined = it.unjoined + (memberId to e.chatMessage())) }
        } finally {
            if (roomStillOwned(ref, gen)) {
                updateScreen(ref) { it.copy(rejoining = it.rejoining - memberId) }
            }
        }
        if (!roomStillOwned(ref, gen)) return
        readRoom(ref)
    }

    fun launchRejoinPeer(memberId: String): Job = chat.onModel { rejoinPeer(memberId) }

    // MARK: - Files

    /** Upload files one at a time for the next message (`groups.attachment.upload`). */
    suspend fun attach(files: List<GroupFile>) {
        val ref = _state.value.open ?: return
        if (!hasGateway(ref.gatewayId)) return
        val gen = screenGeneration(ref)
        if (screen(ref).composerLocked) return
        updateScreen(ref) { it.copy(uploading = true, error = null) }
        try {
            for (file in files) {
                try {
                    val attachment = client.groupUpload(
                        ref.gatewayId, null, ref.roomId, file.name,
                        file.mime ?: mimeType(file.name), Base64.getEncoder().encodeToString(file.data),
                    )
                    if (!roomStillOwned(ref, gen)) return
                    updateScreen(ref) { it.copy(attachments = it.attachments + attachment) }
                    dropHandedBackSend(ref)
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    if (!roomStillOwned(ref, gen)) return
                    updateScreen(ref) { it.copy(error = "Could not attach ${file.name}: ${e.chatMessage()}") }
                }
            }
        } finally {
            if (roomStillOwned(ref, gen)) {
                updateScreen(ref) { it.copy(uploading = false) }
            }
        }
    }

    fun launchAttach(files: List<GroupFile>): Job = chat.onModel { attach(files) }

    fun removeAttachment(id: String) {
        val ref = _state.value.open ?: return
        val current = screen(ref)
        if (current.composerLocked) return
        val existed = current.attachments.any { it.attachmentId == id }
        updateScreen(ref) { screen ->
            if (screen.composerLocked) screen else screen.copy(attachments = screen.attachments.filter { it.attachmentId != id })
        }
        if (existed) dropHandedBackSend(ref)
    }

    suspend fun saveAttachment(attachment: GroupAttachment, event: GroupEvent) {
        val ref = _state.value.open ?: return
        try {
            val data = client.groupDownload(ref.gatewayId, null, ref.roomId, event.eventId, attachment.attachmentId)
            val saver = chat.fileSaver
            if (saver == null) {
                chat._lastError.value = "Saving files is not available here."
                return
            }
            val outcome = saver.save(data, attachment.name, attachment.mime)
            if (outcome is FileSaveOutcome.Failed) {
                chat._lastError.value = "Could not save ${attachment.name}: ${outcome.message}"
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            chat._lastError.value = "Could not download ${attachment.name}: ${e.chatMessage()}"
        }
    }

    fun launchSaveAttachment(attachment: GroupAttachment, event: GroupEvent): Job =
        chat.onModel { saveAttachment(attachment, event) }

    /** Where an attachment of the open room is downloaded on the device ([MessageFiles.attachmentKey]); `null` with no room open. */
    fun attachmentKey(attachment: GroupAttachment, event: GroupEvent): String? {
        val ref = _state.value.open ?: return null
        return chat.messageFiles.attachmentKey(ref.gatewayId, attachmentId(ref, attachment, event))
    }

    /** The attachment's download on the device, looked for off the main thread. */
    suspend fun findAttachment(attachment: GroupAttachment, event: GroupEvent): DownloadedFile? {
        val ref = _state.value.open ?: return null
        return chat.messageFiles.findAttachment(ref.gatewayId, attachmentId(ref, attachment, event), attachment.name)
    }

    /**
     * A tap on an attachment, as on a chat's file: downloaded once (`groups.attachment.download`),
     * with a ring and Cancel, then opened with an app; once on the device it opens at once.
     */
    fun launchOpenAttachment(attachment: GroupAttachment, event: GroupEvent): Job? {
        val ref = _state.value.open ?: return null
        return chat.messageFiles.launchTapAttachment(
            ref.gatewayId, attachmentId(ref, attachment, event), attachment.name, attachment.size?.toLong(),
            // Opens when done only while its room is still the one on screen.
            openWhenDone = { chat.isAppActive && _state.value.open == ref },
        ) { client.groupDownload(ref.gatewayId, null, ref.roomId, event.eventId, attachment.attachmentId) }
    }

    private fun attachmentId(ref: GroupRoomRef, attachment: GroupAttachment, event: GroupEvent) =
        "group:${ref.roomId}/${event.eventId}/${attachment.attachmentId}"

    /** The gateway's capability list says it takes `method` (an unknown list allows it). */
    fun supports(gatewayId: String, method: String): Boolean =
        _state.value.caps[gatewayId]?.methods?.contains(method) ?: true

    // MARK: - Creating

    /**
     * Bots a new room may seat with [hostId] as its home: its own bots (those `groups.create` will
     * seat), and reachable bots on other connected gateways when the host seats peers.
     */
    fun candidates(hostId: String): List<RosterBot> {
        val caps = _state.value.caps[hostId]
        val seatable = caps?.seatableProfiles?.toSet()
        return chat.botRoster.filter { bot ->
            if (!bot.reachable || !chat.isConnected(bot.gatewayId) || bot.isHidden) return@filter false
            if (bot.gatewayId == hostId) seatable?.contains(bot.name) ?: true else caps?.seatsPeers == true
        }
    }

    fun defaultName(bots: List<RosterBot>, hostId: String): String {
        val taken = _state.value.rooms[hostId]?.value.orEmpty().map { it.name }
        return groupDefaultName(bots.map { chat.botDisplayName(it) }, taken)
    }

    /** Create a room on [hostId] and open it. Returns why it failed, or null. */
    suspend fun create(hostId: String, name: String, bots: List<RosterBot>): String? {
        if (_state.value.createBusy) return null
        val entered = name.trim()
        val picks = bots.map { bot ->
            GroupMemberPick(bot.gatewayId, bot.name, BotRules.handle(bot), chat.botDisplayName(bot), bot.gatewayName)
        }
        _state.update { it.copy(createBusy = true) }
        try {
            val outcome = client.groupCreate(
                hostId, null, if (entered.isEmpty()) defaultName(bots, hostId) else entered.take(64), picks,
            )
            if (!hasGateway(hostId)) return null
            val ref = GroupRoomRef(hostId, outcome.room.roomId)
            _state.update { s ->
                val rooms = listOf(outcome.room) + s.rooms[hostId]?.value.orEmpty().filter { it.roomId != outcome.room.roomId }
                s.copy(rooms = s.rooms + (hostId to LoadState.Loaded(rooms)), creating = false)
            }
            updateScreen(ref) { screen ->
                screen.copy(
                    unjoined = screen.unjoined + outcome.unjoined.associate { it.memberId to it.message },
                    detailsOpen = outcome.unjoined.isNotEmpty(),
                )
            }
            openRoom(ref)
            return null
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            return e.chatMessage()
        } finally {
            _state.update { it.copy(createBusy = false) }
        }
    }

    fun requestNewGroupChat() {
        _state.update { it.copy(createError = null, creating = true) }
        launchRefreshAllRooms()
    }

    fun dismissNewGroupChat() {
        _state.update { it.copy(creating = false, createError = null) }
    }

    // MARK: - The bot relay

    /**
     * Turn the relay on or off and remember it. Off by default: nothing tells this app whether a
     * Hermes Desktop already relays the same gateways, and two relays undo each other's work.
     * While it is on, `ActiveWorkService` holds it as a `specialUse` foreground service.
     */
    fun setBotRelayEnabled(enabled: Boolean) {
        _state.update { it.copy(relayEnabled = enabled) }
        chat.preferences.setBotRelayEnabled(enabled)
        chat.syncBackgroundWork()
        chat.onModel {
            client.setBotRelay(enabled)
            refreshBotRelayStatus()
        }
    }

    /** Start-up: apply the stored choice once the gateways have connected. */
    suspend fun applyStoredBotRelay() {
        val enabled = chat.preferences.botRelayEnabled()
        _state.update { it.copy(relayEnabled = enabled) }
        chat.syncBackgroundWork()
        if (enabled) client.setBotRelay(true)
    }

    fun refreshBotRelayStatus() {
        _state.update { it.copy(relayStatus = client.botRelayStatus()) }
    }

    companion object {
        // `groups.changed` is flat: `{"room_ids": [...] | null, "broadcast_id": "..."}`.
        private val BROADCAST_ID = Regex(""""broadcast_id"\s*:\s*"((?:[^"\\]|\\.)*)"""")
        private val ROOM_IDS = Regex(""""room_ids"\s*:\s*\[([^\]]*)]""")
        private val JSON_STRING = Regex(""""((?:[^"\\]|\\.)*)"""")

        fun memberName(member: GroupMember): String = member.displayName ?: member.handle

        fun mimeType(name: String): String =
            URLConnection.guessContentTypeFromName(name) ?: "application/octet-stream"

        /** The relay's status line (`GatewaySettingsView.swift:295-301`). */
        fun relayStatusLine(status: BotRelayStatus): String {
            val routes = status.routes.toInt()
            val gateways = status.gateways.toInt()
            return "Watching $routes outbox${if (routes == 1) "" else "es"} on $gateways gateway${if (gateways == 1) "" else "s"}" +
                " · ${status.delivered} delivered · ${status.waiting} waiting"
        }

        /** A peer member's join state, as the details pane names it (`GroupViews.swift:631-638`). */
        fun peerStatus(status: String): String = when (status) {
            "ready" -> "Joined"
            "needs_reauthorization" -> "Access ended"
            "unavailable" -> "Not answering"
            else -> "Not joined"
        }
    }
}
