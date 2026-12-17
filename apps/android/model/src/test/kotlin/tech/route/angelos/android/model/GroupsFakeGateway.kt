package tech.route.angelos.android.model

import tech.route.angelos.android.core.BotRelayStatus
import tech.route.angelos.android.core.BotRoster
import tech.route.angelos.android.core.BotScreen
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.DisplayLease
import tech.route.angelos.android.core.DisplayLeaseHolder
import tech.route.angelos.android.core.DisplayStatus
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.GroupAttachment
import tech.route.angelos.android.core.GroupCapabilities
import tech.route.angelos.android.core.GroupCreateOutcome
import tech.route.angelos.android.core.GroupDraft
import tech.route.angelos.android.core.GroupDriverStatus
import tech.route.angelos.android.core.GroupEvent
import tech.route.angelos.android.core.GroupEventRole
import tech.route.angelos.android.core.GroupMember
import tech.route.angelos.android.core.GroupMemberPick
import tech.route.angelos.android.core.GroupPeerPin
import tech.route.angelos.android.core.GroupPeerStatus
import tech.route.angelos.android.core.GroupPeerTarget
import tech.route.angelos.android.core.GroupPendingAction
import tech.route.angelos.android.core.GroupPendingSend
import tech.route.angelos.android.core.GroupRoom
import tech.route.angelos.android.core.GroupRoomRead
import tech.route.angelos.android.core.GroupRoomState
import tech.route.angelos.android.core.GroupSendOutcome
import tech.route.angelos.android.core.GroupsMode
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.NoPointer
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.ScreenListener
import tech.route.angelos.android.core.ScreenPixelFormat
import tech.route.angelos.android.core.ScreenState
import tech.route.angelos.android.core.ScreenUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.TranscriptMessage
import java.util.Collections
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay

/**
 * The recording client double for Batch 7 and Bot Screen (`FakeGatewayClient.swift:1061-1243`):
 * the same call strings, the same defaults, the rest delegated to a real (unconnected) core.
 */
internal class GroupsFakeGateway(core: HermesClientInterface) : HermesClientInterface by core, GroupSendDropper {
    private lateinit var listener: GatewayListener
    private val log = Collections.synchronizedList(mutableListOf<String>())
    val fail = mutableMapOf<String, Exception>()

    val calls: List<String> get() = synchronized(log) { log.toList() }

    fun calls(prefix: String): List<String> = calls.filter { it.startsWith(prefix) }

    private fun record(call: String) {
        log += call
        fail[call.substringBefore(' ')]?.let { throw it }
    }

    fun emitGateway(gatewayId: String, type: String, payloadJson: String) =
        listener.onGatewayEvent(gatewayId, type, payloadJson)

    fun emitConnection(gatewayId: String, status: ConnectionStatus) =
        listener.onConnectionState(gatewayId, status)

    override fun setListener(listener: GatewayListener) {
        this.listener = listener
    }

    override fun hasRestAccess(gatewayId: String): Boolean = true

    override suspend fun connect(gatewayId: String) = record("connect $gatewayId")

    override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = listOf(
        ProfileSessions(
            ProfileSummary("default", null, true, null, null),
            sessions = listOf(SessionSummary("s1", "default", "S1", 4u, null, 1u, false, null, null, "gui")),
            error = null,
        ),
    )

    override suspend fun resumeSession(
        gatewayId: String,
        sessionId: String,
        profile: String?,
        includeMessages: Boolean,
    ): SessionSnapshot {
        record("resumeSession $gatewayId $sessionId")
        val row = TranscriptMessage("user", "History", null, null, null, null, null, 1L, null)
        return SessionSnapshot(
            sessionId = sessionId,
            storedSessionId = sessionId,
            profile = profile ?: "default",
            running = false,
            revision = 1L,
            executionGeneration = 1L,
            messageCount = 1u,
            messages = listOf(row),
            pending = emptyList(),
            info = emptySessionInfo.copy(title = "S1"),
        )
    }

    // MARK: - Bots (the roster the create flow picks from)

    val botRosters = mutableMapOf<String, BotRoster>()

    override suspend fun botRoster(gatewayId: String): BotRoster =
        botRosters[gatewayId] ?: BotRoster(listOf(ProfileSummary("default", null, true, null, null)), true, null)

    // MARK: - Bot Screen (`ScreenTests.swift`)

    /** "gateway/profile" → what `displayStatus` answers (`displayStart` sets it running). */
    val screenStatuses = Collections.synchronizedMap(mutableMapOf<String, DisplayStatus>())
    /** `displayStatus` answers after this long (read when the call starts). */
    var screenStatusDelayMs: Long? = null
    private val openedScreens = Collections.synchronizedList(mutableListOf<Pair<ScreenListener, FakeBotScreen>>())

    /** Every `openBotScreen`: the listener the model handed over and the handle it got back. */
    val screens: List<Pair<ScreenListener, FakeBotScreen>> get() = synchronized(openedScreens) { openedScreens.toList() }

    override suspend fun displayStatus(gatewayId: String, profile: String): DisplayStatus {
        record("displayStatus $profile")
        val answer = screenStatuses["$gatewayId/$profile"]
        screenStatusDelayMs?.let { delay(it) }
        return answer ?: throw HermesException.Rpc(5300L, "profile '$profile' not found")
    }

    override suspend fun displayStart(gatewayId: String, profile: String): DisplayStatus {
        record("displayStart $profile")
        val status = (screenStatuses["$gatewayId/$profile"] ?: displayStatus(profile = profile, running = false))
            .copy(running = true, display = ":20")
        screenStatuses["$gatewayId/$profile"] = status
        return status
    }

    override suspend fun openBotScreen(gatewayId: String, profile: String, listener: ScreenListener): BotScreen {
        record("openBotScreen $profile")
        val handle = FakeBotScreen()
        openedScreens += listener to handle
        return handle
    }

    // MARK: - Batch 7: group chats

    /** gateway id → what `groupCapabilities` answers (default: canonical, every method). */
    val groupCaps = mutableMapOf<String, GroupCapabilities>()
    val groupRoomList = mutableMapOf<String, List<GroupRoom>>()
    /** room id → the reads `groupRead` answers in turn (the last one repeats). */
    val groupReads = mutableMapOf<String, MutableList<GroupRoomRead>>()
    /** What `groupSend` answers in turn (default: sent). */
    val groupSendOutcomes = mutableListOf<GroupSendOutcome>()
    val groupPending = mutableMapOf<String, GroupPendingSend>()
    var groupCreateOutcome: GroupCreateOutcome? = null
    var groupSendDelayMs: Long? = null
    var groupSendGate: CompletableDeferred<Unit>? = null
    var groupReadGate: CompletableDeferred<Unit>? = null
    private var uploadCounter = 0

    override suspend fun groupCapabilities(gatewayId: String, profile: String?): GroupCapabilities {
        record("groupCapabilities $gatewayId")
        return groupCaps[gatewayId] ?: groupCapabilities()
    }

    override suspend fun groupRooms(gatewayId: String, profile: String?): List<GroupRoom> {
        record("groupRooms $gatewayId")
        return groupRoomList[gatewayId].orEmpty()
    }

    override suspend fun groupRead(gatewayId: String, profile: String?, roomId: String, fresh: Boolean): GroupRoomRead {
        record("groupRead $roomId fresh=$fresh")
        groupReadGate?.await()
        val reads = groupReads[roomId]
        if (reads.isNullOrEmpty()) throw HermesException.Refused("not_found", "not_found")
        return if (reads.size > 1) reads.removeAt(0) else reads[0]
    }

    override fun groupPendingSend(gatewayId: String, profile: String?, roomId: String): GroupPendingSend? {
        record("groupPendingSend $roomId")
        return groupPending[roomId]
    }

    override fun groupDropSend(gatewayId: String, profile: String?, roomId: String): Boolean {
        record("groupDropSend $roomId")
        return groupPending.remove(roomId) != null
    }

    override fun groupDropSendIfMatching(
        gatewayId: String,
        profile: String?,
        roomId: String,
        expectedEventId: String,
    ): Boolean {
        record("groupDropSendIfMatching $roomId $expectedEventId")
        val existing = groupPending[roomId] ?: return false
        if (!existing.handedBack || existing.eventId != expectedEventId) return false
        groupPending.remove(roomId)
        return true
    }

    override suspend fun groupUpload(
        gatewayId: String,
        profile: String?,
        roomId: String,
        name: String,
        mime: String,
        dataBase64: String,
    ): GroupAttachment {
        record("groupUpload $roomId $name")
        val id = "att-${++uploadCounter}"
        return GroupAttachment(id, "file", name, mime, dataBase64.length.toULong())
    }

    override suspend fun groupSend(gatewayId: String, profile: String?, roomId: String, draft: GroupDraft): GroupSendOutcome {
        record("groupSend $roomId ${draft.text} thread=${draft.threadId ?: "-"} files=${draft.attachments.size}")
        groupSendDelayMs?.let { delay(it) }
        groupSendGate?.await()
        if (groupSendOutcomes.isNotEmpty()) return groupSendOutcomes.removeAt(0)
        return GroupSendOutcome.Sent(groupEvent(seq = 99, kind = "message.user", text = draft.text, own = true))
    }

    override suspend fun groupStop(gatewayId: String, profile: String?, roomId: String, fresh: Boolean, roomWorking: Boolean): UInt {
        record("groupStop $roomId fresh=$fresh")
        return 1u
    }

    override suspend fun groupAct(
        gatewayId: String,
        profile: String?,
        roomId: String,
        action: GroupPendingAction,
        choice: String?,
        memberName: String,
    ) = record("groupAct ${action.kind} ${action.taskId} ${choice ?: "-"}")

    override suspend fun groupContinue(gatewayId: String, profile: String?, roomId: String, discussionEventId: String) =
        record("groupContinue $discussionEventId")

    override suspend fun groupRename(gatewayId: String, profile: String?, roomId: String, name: String): GroupRoom {
        record("groupRename $roomId $name")
        return groupRoom(roomId, name = name)
    }

    override suspend fun groupDisband(gatewayId: String, profile: String?, roomId: String) = record("groupDisband $roomId")

    override suspend fun groupCreate(gatewayId: String, profile: String?, name: String, picks: List<GroupMemberPick>): GroupCreateOutcome {
        record("groupCreate $gatewayId $name " + picks.joinToString(",") { "${it.gatewayId}/${it.profile}" })
        return groupCreateOutcome ?: GroupCreateOutcome(groupRoom("new-room", name = name), emptyList())
    }

    override suspend fun groupRejoinPeer(gatewayId: String, profile: String?, roomId: String, memberId: String) =
        record("groupRejoinPeer $memberId")

    override suspend fun groupRenewPeers(gatewayId: String, profile: String?, roomId: String, state: GroupRoomState) {
        runCatching { record("groupRenewPeers $roomId") }
    }

    override fun groupForget(gatewayId: String, profile: String?, roomId: String) {
        runCatching { record("groupForget $roomId") }
    }

    // MARK: - Batch 7: the bot relay

    @Volatile var relayEnabled = false

    override suspend fun setBotRelay(enabled: Boolean) {
        runCatching { record("setBotRelay $enabled") }
        relayEnabled = enabled
    }

    override fun botRelayStatus(): BotRelayStatus = BotRelayStatus(relayEnabled, 0u, 0u, 0uL, 0u, null)

    companion object {
        fun displayStatus(
            profile: String = "work",
            running: Boolean = true,
            installed: Boolean = true,
            supported: Boolean = true,
            blocker: String? = null,
            holder: DisplayLeaseHolder = DisplayLeaseHolder.AGENT,
            epoch: Long = 1L,
        ) = DisplayStatus(
            profile = profile,
            supported = supported,
            installed = installed,
            missing = if (installed) emptyList() else listOf("Xvnc"),
            running = running,
            pid = if (running) 4242L else null,
            display = if (running) ":20" else null,
            geometry = "1280x800",
            installCommand = if (installed) null else "sudo apt-get install -y tigervnc-standalone-server xfce4",
            browser = null,
            blocker = blocker,
            memoryAvailableMb = 4096L,
            memoryLimitMb = null,
            placement = "gateway",
            lease = DisplayLease(holder, null, 1.0, epoch, ""),
            profileKey = "/home/ana/.hermes/profiles/$profile",
        )

        fun groupCapabilities(mode: GroupsMode = GroupsMode.CANONICAL, seatsPeers: Boolean = true) = GroupCapabilities(
            mode = mode,
            methods = null,
            features = emptyList(),
            authorityGatewayId = "install:home",
            seatableProfiles = null,
            seatsPeers = seatsPeers,
            lend = GroupPeerTarget(false, null, null, false, "peer_invite_unsupported"),
        )

        fun groupMember(id: String, peer: Boolean = false) = GroupMember(
            memberId = id,
            profile = id,
            handle = id,
            displayName = id.replaceFirstChar { it.uppercase() },
            peer = if (peer) GroupPeerPin("install:b", "d", id) else null,
        )

        fun groupRoom(
            id: String,
            name: String = "Team",
            members: List<GroupMember> = listOf(groupMember("ada"), groupMember("linus")),
            updatedAt: Double = 1.0,
            latestSeq: Long = 1L,
        ) = GroupRoom(id, name, members, "install:home", 1L, 1L, 1.0, updatedAt, null, latestSeq)

        fun groupEvent(
            seq: Long,
            kind: String = "message.member",
            text: String = "hi",
            member: String? = "ada",
            own: Boolean = false,
            role: GroupEventRole? = null,
            discussion: String? = null,
        ) = GroupEvent(
            roomId = "r",
            seq = seq,
            eventId = "e$seq",
            kind = kind,
            role = role ?: if (kind.startsWith("message")) GroupEventRole.MESSAGE else GroupEventRole.HIDDEN,
            actorKind = if (own) "user" else "member",
            actorId = if (own) "desktop" else member.orEmpty(),
            actorProfile = null,
            actorDisplayName = null,
            own = own,
            scheduled = false,
            createdAt = 1.0,
            text = text,
            threadId = "t",
            discussionEventId = discussion,
            memberId = if (own) null else member,
            status = null,
            reason = null,
            memberIds = emptyList(),
            leadMemberId = null,
            attachments = emptyList(),
            payloadJson = "{}",
        )

        fun groupState(
            room: GroupRoom,
            working: Boolean = false,
            changeEvents: Boolean = false,
            driver: Boolean = true,
            actions: List<GroupPendingAction> = emptyList(),
            peers: List<GroupPeerStatus> = emptyList(),
        ) = GroupRoomState(
            room = room,
            context = null,
            driver = if (driver) {
                GroupDriverStatus(true, working, false, emptyMap(), actions, emptyList(), null, 3L, 5L, listOf("everyone"))
            } else {
                null
            },
            changeEvents = changeEvents,
            peers = peers,
        )
    }
}

/** A screen handle with no Rust object behind it, counting what the model asks of it. */
internal class FakeBotScreen : BotScreen(NoPointer) {
    @Volatile var closes = 0
    @Volatile var reconnects = 0
    @Volatile var format = ScreenPixelFormat.BGRA

    override fun closeStream() {
        closes += 1
    }

    override fun reconnect() {
        reconnects += 1
    }

    override fun state(): ScreenState = ScreenState.Connecting

    override fun snapshot(): ScreenUpdate? = null

    override fun setPixelFormat(format: ScreenPixelFormat) {
        this.format = format
    }

    override fun pixelFormat(): ScreenPixelFormat = format
}
