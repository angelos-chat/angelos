package tech.route.angelos.android.model

import tech.route.angelos.android.core.BotRoster
import tech.route.angelos.android.core.GroupCreateOutcome
import tech.route.angelos.android.core.GroupEvent
import tech.route.angelos.android.core.GroupJoinProblem
import tech.route.angelos.android.core.GroupPeerStatus
import tech.route.angelos.android.core.GroupPendingAction
import tech.route.angelos.android.core.GroupPendingSend
import tech.route.angelos.android.core.GroupRoomRead
import tech.route.angelos.android.core.GroupSendOutcome
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSummary
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * JVM port of `Batch7Tests.swift` (`Batch7GroupTests`): group chats the gateway runs, through the
 * recording client double. The core's own behaviour (cursors, the send journal, Stop ids, peers)
 * is tested in `core/tests/groups.rs`.
 */
class Batch7GroupTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val ref = GroupRoomRef("g1", "r1")

    private fun read(
        events: List<GroupEvent>,
        replaced: Boolean = false,
        working: Boolean = false,
        changeEvents: Boolean = false,
        actions: List<GroupPendingAction> = emptyList(),
        peers: List<GroupPeerStatus> = emptyList(),
    ) = GroupRoomRead(
        GroupsFakeGateway.groupState(
            GroupsFakeGateway.groupRoom("r1"),
            working = working,
            changeEvents = changeEvents,
            actions = actions,
            peers = peers,
        ),
        events,
        replaced,
    )

    @Test
    fun groupRoomsAndHostsFollowTheListedGateways() = withModel { fake, model ->
        val groups = model.chat.groups
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("home", name = "Home team"))
        fake.groupRoomList["g2"] = listOf(GroupsFakeGateway.groupRoom("office", name = "Office team"))
        connect(model, "g1")
        assertEquals(listOf("Home team"), groups.listings.map { it.room.name })
        assertEquals(listOf("g1"), groups.hosts.map { it.id })

        model.selectGateway("g1")
        eventually("g1 focused", fake) { model.activeGateway.value?.id == "g1" && !model.gatewaySelectionPending.value }
        connect(model, "g2")
        assertEquals(listOf("Home team"), groups.listings.map { it.room.name })
        assertEquals(listOf("g1"), groups.hosts.map { it.id })

        model.selectGateway("g2")
        eventually("g2 focused", fake) { model.activeGateway.value?.id == "g2" }
        assertEquals(listOf("Office team"), groups.listings.map { it.room.name })
        assertEquals(listOf("g2"), groups.hosts.map { it.id })

        model.chat.setShowAllGateways(true).join()
        assertEquals(setOf("Home team", "Office team"), groups.listings.map { it.room.name }.toSet())
        assertEquals(setOf("g1", "g2"), groups.hosts.map { it.id }.toSet())
    }

    /**
     * A connected gateway's rooms are listed; opening one reads it from the start and keeps
     * polling (a gateway without pushes polls every 2 s); a later read appends.
     */
    @Test
    fun testOpeningARoomReadsItFreshThenAppends() = withModel { fake, model ->
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        fake.groupReads["r1"] = mutableListOf(
            read(listOf(GroupsFakeGateway.groupEvent(seq = 1)), replaced = true),
            read(listOf(GroupsFakeGateway.groupEvent(seq = 2))),
        )
        connect(model, "g1")
        assertEquals(listOf("Team"), model.chat.groups.listings.map { it.room.name })

        model.chat.groups.openRoom(ref)
        assertEquals("groupRead r1 fresh=true", fake.calls("groupRead").first())
        eventually("the poll's read", fake) { model.chat.groups.screen(ref).events.size == 2 }
        assertEquals(listOf(1L, 2L), model.chat.groups.screen(ref).events.map { it.seq })
    }

    /**
     * `groups.changed` naming the open room re-reads it; one naming another room does not, and a
     * copy of a broadcast already seen is skipped.
     */
    @Test
    fun testGroupsChangedReReadsTheOpenRoomOnce() = withModel { fake, model ->
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        fake.groupReads["r1"] = mutableListOf(read(emptyList(), replaced = true, changeEvents = true))
        connect(model, "g1")
        model.chat.groups.openRoom(ref)
        val before = fake.calls("groupRead").size

        fake.emitGateway("g1", "groups.changed", """{"room_ids":["other"],"broadcast_id":"b1"}""")
        delay(80)
        assertEquals("another room moved", before, fake.calls("groupRead").size)

        fake.emitGateway("g1", "groups.changed", """{"room_ids":["r1"],"broadcast_id":"b2"}""")
        eventually("the re-read", fake) { fake.calls("groupRead").size == before + 1 }
        fake.emitGateway("g1", "groups.changed", """{"room_ids":["r1"],"broadcast_id":"b2"}""")
        delay(80)
        assertEquals("a copy of the same broadcast", before + 1, fake.calls("groupRead").size)

        fake.emitGateway("g1", "groups.changed", """{"broadcast_id":"b3"}""")
        eventually("a process-wide change", fake) { fake.calls("groupRead").size == before + 2 }
    }

    /**
     * Sent clears the composer; handed back returns the words with the reason; kept locks the
     * composer with Retry, which resends exactly that.
     */
    @Test
    fun testSendOutcomesShapeTheComposer() = withModel { fake, model ->
        val groups = model.chat.groups
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        fake.groupReads["r1"] = mutableListOf(read(emptyList(), replaced = true))
        connect(model, "g1")
        groups.openRoom(ref)

        groups.setDraft("hello team")
        groups.send()
        assertEquals("", groups.screen(ref).draft)
        assertEquals("groupSend r1 hello team thread=- files=0", fake.calls("groupSend").last())

        val pending = GroupPendingSend("e1", "maybe", "e1", emptyList(), 1u, false)
        fake.groupSendOutcomes += GroupSendOutcome.Kept("may already have been sent", pending)
        groups.setDraft("maybe")
        groups.send()
        assertEquals("e1", groups.screen(ref).pending?.eventId)
        assertTrue(groups.screen(ref).composerLocked)
        groups.setDraft("typed meanwhile")
        assertEquals("the composer is locked while a send is unconfirmed", "maybe", groups.screen(ref).draft)

        val back = pending.copy(handedBack = true, text = "too long")
        fake.groupSendOutcomes += GroupSendOutcome.HandedBack("The gateway refused this message. Edit it and send again.", back)
        groups.send()
        assertNull(groups.screen(ref).pending)
        assertEquals("too long", groups.screen(ref).draft)
        assertEquals("The gateway refused this message. Edit it and send again.", groups.screen(ref).sendHint)
    }

    /** A kept send is restored on open and needs an explicit Retry. */
    @Test
    fun testAnUnconfirmedSendIsRestoredOnOpen() = withModel { fake, model ->
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        fake.groupReads["r1"] = mutableListOf(read(emptyList(), replaced = true))
        fake.groupPending["r1"] = GroupPendingSend("e9", "kept", "e9", emptyList(), 2u, false)
        connect(model, "g1")
        model.chat.groups.openRoom(ref)
        val screen = model.chat.groups.screen(ref)
        assertEquals("kept", screen.draft)
        assertEquals("e9", screen.pending?.eventId)
        assertTrue(screen.restoredPending)
        assertTrue("never sent by itself", fake.calls("groupSend").isEmpty())
    }

    /** Stop pressed while a send is on the wire stops again, with a fresh id, once the send settles. */
    @Test
    fun testStopCoversASendInFlight() = withModel { fake, model ->
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        fake.groupReads["r1"] = mutableListOf(read(emptyList(), replaced = true, working = true))
        fake.groupSendDelayMs = 150
        connect(model, "g1")
        model.chat.groups.openRoom(ref)
        model.chat.groups.setDraft("go")
        val send = async { model.chat.groups.send() }
        eventually("the send leaves", fake) { fake.calls("groupSend").isNotEmpty() }
        model.chat.groups.stop()
        send.await()
        assertEquals(listOf("groupStop r1 fresh=false", "groupStop r1 fresh=true"), fake.calls("groupStop"))
    }

    /**
     * Opening a chat takes the place of the room and stops its poll (macOS: selecting a tab,
     * `select(nil)`; on Android a chat opens in the Chats destination).
     */
    @Test
    fun testSelectingATabClosesTheRoom() = withModel { fake, model ->
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        fake.groupReads["r1"] = mutableListOf(read(emptyList(), replaced = true))
        connect(model, "g1")
        model.chat.groups.openRoom(ref)
        assertEquals(ref, model.chat.groups.state.value.open)
        model.chat.openSession("g1", "s1", "default").join()
        assertNull(model.chat.groups.state.value.open)
        assertFalse(model.chat.groups.isPolling)
        val reads = fake.calls("groupRead").size
        delay(150)
        assertEquals("no poll after closing", reads, fake.calls("groupRead").size)
    }

    /**
     * Create sends the picks (a peer from another gateway too), opens the room and shows who has
     * not joined.
     */
    @Test
    fun testCreateOpensTheRoomAndNamesUnjoinedPeers() = withModel { fake, model ->
        fake.botRosters["g1"] = BotRoster(listOf(profile("ada"), profile("linus")), true, null)
        fake.botRosters["g2"] = BotRoster(listOf(profile("grace")), true, null)
        fake.groupReads["new-room"] = mutableListOf(read(emptyList(), replaced = true))
        fake.groupCreateOutcome = GroupCreateOutcome(
            GroupsFakeGateway.groupRoom(
                "new-room",
                name = "Ada, Grace",
                members = listOf(GroupsFakeGateway.groupMember("ada"), GroupsFakeGateway.groupMember("grace", peer = true)),
            ),
            listOf(GroupJoinProblem("grace", "Grace has not joined: connect to the computer it runs on, then choose Retry.")),
        )
        connect(model, "g1")
        connect(model, "g2")
        eventually("rosters", fake) {
            model.chat.bots.value.rosters["g1"]?.value != null && model.chat.bots.value.rosters["g2"]?.value != null
        }
        val picks = listOf(requireNotNull(model.chat.bot("g1::ada")), requireNotNull(model.chat.bot("g2::grace")))
        assertTrue(
            "a host that seats peers offers other gateways' bots",
            model.chat.groups.candidates("g1").any { it.id == "g2::grace" },
        )

        val error = model.chat.groups.create("g1", "", picks)
        assertNull(error)
        assertEquals("groupCreate g1 Ada, Grace g1/ada,g2/grace", fake.calls("groupCreate").last())
        val opened = GroupRoomRef("g1", "new-room")
        assertEquals(opened, model.chat.groups.state.value.open)
        assertTrue(model.chat.groups.screen(opened).detailsOpen)
        assertNotNull(model.chat.groups.screen(opened).unjoined["grace"])

        fake.groupCaps["g1"] = GroupsFakeGateway.groupCapabilities(seatsPeers = false)
        model.chat.groups.refreshRooms("g1")
        assertFalse(model.chat.groups.candidates("g1").any { it.id == "g2::grace" })
    }

    /** Disband closes the room and takes it off the list; a refusal keeps both and says why. */
    @Test
    fun testDisbandClosesAndForgets() = withModel { fake, model ->
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        fake.groupReads["r1"] = mutableListOf(read(emptyList(), replaced = true))
        connect(model, "g1")
        model.chat.groups.openRoom(ref)
        fake.fail["groupDisband"] = HermesException.Unavailable("The group chat has been kept. Try again.")
        val refused = model.chat.groups.disband(ref)
        assertEquals("The group chat has been kept. Try again.", refused)
        assertEquals(ref, model.chat.groups.state.value.open)

        fake.fail.remove("groupDisband")
        fake.groupRoomList["g1"] = emptyList()
        val ended = model.chat.groups.disband(ref)
        assertNull(ended)
        assertNull(model.chat.groups.state.value.open)
        assertTrue(model.chat.groups.listings.isEmpty())
        assertEquals("Ended “Team”.", model.chat.lastNotice.value)
    }

    /** Approvals and Continue go to the core with what the card shows. */
    @Test
    fun testPendingActionsAndContinue() = withModel { fake, model ->
        val approval = GroupPendingAction("approval", "ada", "t1", 2L, "q1", "ls", null, listOf("once", "deny"), true)
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        fake.groupReads["r1"] = mutableListOf(read(emptyList(), replaced = true, actions = listOf(approval)))
        connect(model, "g1")
        model.chat.groups.openRoom(ref)
        model.chat.groups.act(approval, "once")
        model.chat.groups.continueDiscussion("d1")
        assertEquals(listOf("groupAct approval t1 once"), fake.calls("groupAct"))
        assertEquals(listOf("groupContinue d1"), fake.calls("groupContinue"))
    }

    /**
     * The relay is off by default; the switch is stored and applied at the next launch. Android:
     * while it is on, the background-work summary holds it (the `specialUse` service, §3.12).
     */
    @Test
    fun testTheRelaySwitchIsStoredAndOffByDefault() = withStoredModel { fake, model, preferences, manager ->
        delay(100)
        assertFalse(model.chat.groups.state.value.relayEnabled)
        assertTrue("nothing is switched on at launch", fake.calls("setBotRelay").isEmpty())
        assertFalse(model.backgroundWork.value.isActive)

        model.chat.groups.setBotRelayEnabled(true)
        eventually("the core told", fake) { fake.calls("setBotRelay") == listOf("setBotRelay true") }
        assertTrue(model.backgroundWork.value.relayOn)
        assertTrue(model.backgroundWork.value.isActive)
        assertFalse("the relay alone holds no dataSync work", model.backgroundWork.value.hasWork)
        assertEquals(BackgroundWorkSummary.RELAY_TEXT, model.backgroundWork.value.notificationText)

        val next = AppModel(manager, fake, preferences = preferences, mainDispatcher = dispatcher(), ioDispatcher = dispatcher())
        try {
            eventually("the stored switch applied", fake) { next.chat.groups.state.value.relayEnabled }
            eventually("the core told again", fake) { fake.calls("setBotRelay").size == 2 }
            assertEquals("setBotRelay true", fake.calls("setBotRelay").last())
            assertTrue(next.backgroundWork.value.relayOn)
        } finally {
            next.close()
        }

        model.chat.groups.setBotRelayEnabled(false)
        eventually("switched off", fake) { fake.calls("setBotRelay").last() == "setBotRelay false" }
        assertFalse(model.backgroundWork.value.isActive)
        assertFalse(preferences.botRelayEnabled())
    }

    /**
     * Peers (Android addition, from `HermesAppModel+Groups.swift`'s rules): opening a room with
     * peers renews their grants, as does a send; a peer that has not joined is retried, and a
     * failed retry says why.
     */
    @Test
    fun testPeersAreRenewedAndAnUnjoinedPeerIsRetried() = withModel { fake, model ->
        val groups = model.chat.groups
        val peers = listOf(GroupPeerStatus("grace", "needs_reauthorization"))
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        fake.groupReads["r1"] = mutableListOf(read(emptyList(), replaced = true, peers = peers))
        connect(model, "g1")
        groups.openRoom(ref)
        eventually("the grants renewed on open", fake) { fake.calls("groupRenewPeers") == listOf("groupRenewPeers r1") }

        groups.setDraft("@grace hello")
        groups.send()
        assertEquals("a send renews them first", 2, fake.calls("groupRenewPeers").size)
        assertEquals("Access ended", GroupChats.peerStatus(groups.screen(ref).state!!.peers.single().status))

        fake.fail["groupRejoinPeer"] = HermesException.Unavailable("Grace's computer did not answer.")
        groups.rejoinPeer("grace")
        assertEquals("Grace's computer did not answer.", groups.screen(ref).unjoined["grace"])
        assertTrue(groups.screen(ref).rejoining.isEmpty())

        fake.fail.remove("groupRejoinPeer")
        groups.rejoinPeer("grace")
        assertNull(groups.screen(ref).unjoined["grace"])
        assertEquals(listOf("groupRejoinPeer grace", "groupRejoinPeer grace"), fake.calls("groupRejoinPeer"))
    }

    /**
     * Handed-back sends restore only on first open (re-opening never clobbers a newer composer
     * draft) and are dropped atomically via `groupDropSendIfMatching` on edit, attachment change,
     * or reply change.
     */
    @Test
    fun testHandedBackSendRestoresOnlyOnFirstOpenAndDropsViaIfMatchingOnEdits() = withModel { fake, model ->
        val groups = model.chat.groups
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        val evt = GroupsFakeGateway.groupEvent(seq = 1, text = "hi")
        fake.groupReads["r1"] = mutableListOf(read(listOf(evt), replaced = true))
        fake.groupPending["r1"] = GroupPendingSend("ev-hb-1", "stale handed back", "ev-hb-1", emptyList(), 1u, true)
        connect(model, "g1")

        // First open restores the handed-back draft and records its event id.
        groups.openRoom(ref)
        assertEquals("stale handed back", groups.screen(ref).draft)
        assertEquals("ev-hb-1", groups.screen(ref).handedBackEventId)
        assertEquals(1, fake.calls("groupPendingSend").size)

        // Editing the draft drops the journal entry via `groupDropSendIfMatching` with the exact event id.
        groups.setDraft("fresh user draft")
        eventually("drop on edit", fake) { fake.calls("groupDropSendIfMatching") == listOf("groupDropSendIfMatching r1 ev-hb-1") }
        assertTrue("never uses unguarded groupDropSend", fake.calls("groupDropSend ").isEmpty())
        assertNull(groups.screen(ref).handedBackEventId)

        // Closing and re-opening the room must NOT re-read the journal or overwrite the newer draft.
        fake.groupPending["r1"] = GroupPendingSend("ev-hb-old", "should not clobber", "ev-hb-old", emptyList(), 1u, true)
        groups.closeRoom()
        groups.openRoom(ref)
        assertEquals("re-open must not query journal again", 1, fake.calls("groupPendingSend").size)
        assertEquals("fresh user draft", groups.screen(ref).draft)

        // Handed-back from send() drops on attach, removeAttachment, replyTo, and cancelReply.
        val hb2 = GroupPendingSend("ev-hb-2", "retry attach", "ev-hb-2", emptyList(), 1u, true)
        fake.groupPending["r1"] = hb2
        fake.groupSendOutcomes += GroupSendOutcome.HandedBack("refused", hb2)
        groups.send()
        assertEquals("ev-hb-2", groups.screen(ref).handedBackEventId)
        groups.attach(listOf(GroupFile("note.txt", "hi".toByteArray(), "text/plain")))
        eventually("drop on attach", fake) { fake.calls("groupDropSendIfMatching").contains("groupDropSendIfMatching r1 ev-hb-2") }
        val attachedId = groups.screen(ref).attachments.single().attachmentId

        val hb3 = GroupPendingSend("ev-hb-3", "retry remove", "ev-hb-3", groups.screen(ref).attachments, 1u, true)
        fake.groupPending["r1"] = hb3
        fake.groupSendOutcomes += GroupSendOutcome.HandedBack("refused", hb3)
        groups.send()
        groups.removeAttachment(attachedId)
        eventually("drop on removeAttachment", fake) { fake.calls("groupDropSendIfMatching").contains("groupDropSendIfMatching r1 ev-hb-3") }

        val hb4 = GroupPendingSend("ev-hb-4", "retry reply", "ev-hb-4", emptyList(), 1u, true)
        fake.groupPending["r1"] = hb4
        fake.groupSendOutcomes += GroupSendOutcome.HandedBack("refused", hb4)
        groups.send()
        groups.replyTo(evt)
        eventually("drop on replyTo", fake) { fake.calls("groupDropSendIfMatching").contains("groupDropSendIfMatching r1 ev-hb-4") }

        val hb5 = GroupPendingSend("ev-hb-5", "retry cancelReply", "ev-hb-5", emptyList(), 1u, true)
        fake.groupPending["r1"] = hb5
        fake.groupSendOutcomes += GroupSendOutcome.HandedBack("refused", hb5)
        groups.send()
        groups.cancelReply()
        eventually("drop on cancelReply", fake) { fake.calls("groupDropSendIfMatching").contains("groupDropSendIfMatching r1 ev-hb-5") }
    }

    /**
     * Removing a gateway while a group send or read is in flight clears `tasks.sending` and
     * prevents the late completion from recreating room screens or re-entering `readRoom`.
     */
    @Test
    fun testRemovingGatewayDuringInFlightSendAndReadNeverRecreatesScreen() = withModel { fake, model ->
        val groups = model.chat.groups
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        fake.groupReads["r1"] = mutableListOf(read(emptyList(), replaced = true))
        connect(model, "g1")
        groups.openRoom(ref)
        groups.setDraft("in flight")

        val sendGate = CompletableDeferred<Unit>()
        val readGate = CompletableDeferred<Unit>()
        fake.groupSendGate = sendGate
        val sendJob = async { groups.send() }
        eventually("send in flight", fake) { ref in groups.tasks.sending }

        fake.groupReadGate = readGate
        val readJob = async { groups.readRoom(ref) }
        eventually("read in flight", fake) { fake.calls("groupRead").size >= 2 }

        model.removeGateway("g1")
        assertTrue("forget clears tasks.sending", groups.tasks.sending.isEmpty())
        assertTrue("forget clears screens", groups.state.value.screens.isEmpty())

        sendGate.complete(Unit)
        readGate.complete(Unit)
        sendJob.await()
        readJob.await()

        assertTrue("late send/read must not recreate screens for removed gateway", groups.state.value.screens.isEmpty())
        assertTrue("tasks.sending stays empty", groups.tasks.sending.isEmpty())
        assertTrue("rooms stays empty", groups.state.value.rooms.isEmpty())
    }

    @Test
    fun testRetryingRestoredPendingKeptClearsRestoredBanner() = withModel { fake, model ->
        val groups = model.chat.groups
        fake.groupRoomList["g1"] = listOf(GroupsFakeGateway.groupRoom("r1"))
        fake.groupReads["r1"] = mutableListOf(read(emptyList(), replaced = true))
        val pending = GroupPendingSend("ev-kept-1", "unconfirmed draft", "ev-kept-1", emptyList(), 1u, false)
        fake.groupPending["r1"] = pending
        connect(model, "g1")

        groups.openRoom(ref)
        assertTrue("first open marks restoredPending banner", groups.screen(ref).restoredPending)
        assertEquals(pending, groups.screen(ref).pending)

        fake.groupSendOutcomes += GroupSendOutcome.Kept("Still waiting for confirmation.", pending)
        groups.send()
        assertFalse("Kept outcome after retry clears stale restoredPending banner", groups.screen(ref).restoredPending)
        assertEquals(pending, groups.screen(ref).pending)
        assertEquals("Still waiting for confirmation.", groups.screen(ref).sendHint)
    }

    // MARK: - Harness

    private fun profile(name: String) = ProfileSummary(name, null, name == "default", null, null)

    private suspend fun connect(model: AppModel, id: String) {
        model.addGateway(remoteGateway(id, "wss://gw.example/api/ws").copy(name = id.uppercase(), isActive = false))
        eventually("$id connected", null) { model.stateFor(id) == ConnectionState.Connected }
        eventually("$id rooms", null) { model.chat.groups.state.value.rooms[id]?.value != null }
    }

    private suspend fun eventually(what: String, fake: GroupsFakeGateway?, condition: () -> Boolean) {
        repeat(400) {
            if (condition()) return
            delay(5)
        }
        assertTrue("timed out waiting for $what; calls: ${fake?.calls}", condition())
    }

    private var currentDispatcher: kotlinx.coroutines.CoroutineDispatcher? = null

    private fun dispatcher() = requireNotNull(currentDispatcher)

    private fun withModel(block: suspend CoroutineScope.(GroupsFakeGateway, AppModel) -> Unit) =
        withStoredModel { fake, model, _, _ -> block(fake, model) }

    private fun withStoredModel(
        block: suspend CoroutineScope.(GroupsFakeGateway, AppModel, InMemoryPreferences, MultiGatewayManager) -> Unit,
    ) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            currentDispatcher = dispatcher
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.newFolder().absolutePath)
                val core = HermesClient(manager)
                val fake = GroupsFakeGateway(core)
                val preferences = InMemoryPreferences()
                val model = AppModel(manager, fake, preferences = preferences, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                model.chat.groups.tasks.pollIntervalMs = 50
                model.chat.groups.tasks.backstopIntervalMs = 60_000
                try {
                    withTimeout(15_000) { block(fake, model, preferences, manager) }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }
}
