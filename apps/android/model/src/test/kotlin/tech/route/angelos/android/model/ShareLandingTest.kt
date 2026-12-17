package tech.route.angelos.android.model

import tech.route.angelos.android.core.BotSession
import tech.route.angelos.android.core.BotRoster
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.RawShareItem
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.prepareSharePayload
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CompletableDeferred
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

class ShareLandingTest {
    @get:Rule
    val temp = TemporaryFolder()

    private fun withModel(
        block: suspend (Batch5BotsTests.BotsFakeGateway, AppModel) -> Unit,
    ) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val regDir = temp.newFolder("reg-${System.nanoTime()}")
                val manager = MultiGatewayManager(regDir.absolutePath)
                manager.addGateway(remoteGateway("g1", "ws://127.0.0.1:1/api/ws"))
                val core = HermesClient(manager)
                val gateway = Batch5BotsTests.BotsFakeGateway(core)
                val model = AppModel(
                    manager = manager,
                    client = gateway,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                )
                try {
                    withTimeout(10_000) {
                        model.connect("g1")
                        eventually { model.stateFor("g1") == ConnectionState.Connected }
                        block(gateway, model)
                    }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }

    private suspend fun eventually(condition: () -> Boolean) {
        repeat(400) {
            if (condition()) return
            delay(5)
        }
        assertTrue("Condition was not met before timeout", condition())
    }

    private fun sampleShare(tag: String): PendingShare {
        val dir = temp.newFolder("share-$tag")
        val file = File(dir, "photo.jpg").apply { writeBytes(byteArrayOf(1, 2, 3, 4)) }
        val payload = prepareSharePayload(
            listOf(
                RawShareItem(
                    id = "img-1",
                    filename = "photo.jpg",
                    mimeType = "image/jpeg",
                    sizeBytes = 4u,
                ),
                RawShareItem(
                    id = "link-1",
                    text = "https://example.com/article",
                    title = "Article title",
                ),
            ),
            0u,
        )
        return PendingShare(
            id = "share-$tag",
            payload = payload,
            stagedFiles = mapOf("img-1" to LocalChatAttachment("photo.jpg", "image/jpeg", file)),
            stagingDir = dir,
        )
    }

    @Test
    fun landShareInSessionPopulatesComposerWithoutSendingAndClearsNoticeWhenEmptied() = withModel { gateway, model ->
        val share = sampleShare("existing")
        val job = model.chat.landShareInSession(
            gatewayId = "g1",
            sessionId = "s1",
            profile = "default",
            title = "S1",
            share = share,
        )
        job.join()

        val ref = SessionRef("g1", "s1")
        val session = model.chat.sessions.value[ref]
        assertNotNull("Target session must be opened", session)
        assertEquals(ref, model.chat.selected.value?.ref)
        assertEquals("Article title\nhttps://example.com/article", session!!.draft.value)
        assertEquals(1, session.attachmentDraft.value.items.size)
        assertEquals("photo.jpg", session.attachmentDraft.value.items.first().name)
        assertEquals(ChatAttachmentChip.Stage.Ready, session.attachmentDraft.value.items.first().stage)
        assertTrue(session.shareLandedNotice.value)
        assertFalse("Landing a share must never auto-send", session.submitting)
        assertFalse("Landing a share must never await a turn", session.awaitingTurn)
        assertTrue("Zero submitPrompt RPCs may be issued", gateway.calls("submitPrompt").isEmpty())

        // Removing the attachment and clearing the draft dismisses the notice.
        val attachmentId = session.attachmentDraft.value.items.first().id
        model.chat.removeAttachment(session, attachmentId)
        eventually { session.attachmentDraft.value.items.isEmpty() }
        assertTrue("Notice stays while draft text remains", session.shareLandedNotice.value)
        session.editDraft("")
        assertFalse("Notice clears once both draft and attachments are empty", session.shareLandedNotice.value)
    }

    @Test
    fun landShareInNewChatOpensDraftWithoutCreateAndLandsWithoutSending() = withModel { gateway, model ->
        val share = sampleShare("new")
        model.chat.landShareInNewChat(gatewayId = "g1", profile = "default", share = share).join()

        val session = model.chat.selected.value
        assertNotNull("New draft must be selected", session)
        assertTrue(session!!.isLocalDraft)
        assertTrue("Draft must not call createSession until first send", gateway.calls("createSession").isEmpty())
        assertEquals("Article title\nhttps://example.com/article", session.draft.value)
        assertEquals(1, session.attachmentDraft.value.items.size)
        assertEquals("photo.jpg", session.attachmentDraft.value.items.first().name)
        assertTrue(session.shareLandedNotice.value)
        assertTrue("Zero submitPrompt RPCs may be issued", gateway.calls("submitPrompt").isEmpty())
    }

    @Test
    fun landShareInProjectChatAndNewDraftInProject() = withModel { gateway, model ->
        val shareExisting = sampleShare("proj-chat")
        model.chat.landShareInSession(
            gatewayId = "g1",
            sessionId = "s-proj",
            profile = "default",
            title = "iOS review",
            share = shareExisting,
            projectLabel = "hermes-native",
        ).join()
        val existing = requireNotNull(model.chat.selected.value)
        assertEquals("hermes-native", existing.draftProjectLabel)
        assertTrue(existing.shareLandedNotice.value)
        assertTrue(gateway.calls("submitPrompt").isEmpty())

        val shareDraft = sampleShare("proj-draft")
        model.chat.landShareInNewChat(
            gatewayId = "g1",
            profile = "default",
            share = shareDraft,
            projectId = "proj-nimbus",
            projectLabel = "Nimbus",
            cwd = "/srv/nimbus",
        ).join()
        val draft = requireNotNull(model.chat.selected.value)
        assertTrue(draft.isLocalDraft)
        assertEquals("proj-nimbus", draft.draftProjectId)
        assertEquals("Nimbus", draft.draftProjectLabel)
        assertEquals("/srv/nimbus", draft.createdCwd)
        assertTrue(gateway.calls("createSession").isEmpty())
        assertEquals(1, draft.attachmentDraft.value.items.size)
        assertTrue(draft.shareLandedNotice.value)
    }

    @Test
    fun landShareInBotChatAwaitsOpenSessionWhenSnapshotIsNull() = withModel { gateway, model ->
        val scoutProfile = ProfileSummary("scout", "Scout", false, null, null)
        gateway.botRosters["g1"] = BotRoster(
            profiles = listOf(ProfileSummary("default", null, true, null, null), scoutProfile),
            botModeProtocol = true,
            installId = null,
        )
        // Existing bot chat causes BotsFakeGateway.openBotChat to return snapshot = null.
        gateway.botChats["g1/scout"] = "botchat-existing"
        val resume = CompletableDeferred<Unit>()
        gateway.resumeGate = resume
        val bot = RosterBot(gatewayId = "g1", gatewayName = "Test gateway", profile = scoutProfile)

        val share = sampleShare("bot")
        model.chat.landShareInBotChat(bot, share, ShareInbox().apply { submit(share) }).join()

        val ref = SessionRef("g1", "botchat-existing")
        val session = model.chat.selected.value
        assertNotNull("Bot chat must be selected after openBotChat completes", session)
        assertEquals(ref, session!!.ref)
        assertEquals("Article title\nhttps://example.com/article", session.draft.value)
        assertEquals(1, session.attachmentDraft.value.items.size)
        assertEquals("photo.jpg", session.attachmentDraft.value.items.first().name)
        assertTrue(session.shareLandedNotice.value)
        assertTrue(share.stagedFiles.values.first().file.exists())
        assertTrue("Zero submitPrompt RPCs may be issued", gateway.calls("submitPrompt").isEmpty())
        val before = session.attachmentDraft.value
        val mapping = model.chat.bots.value.chats[ref]
        assertNotNull(mapping)
        resume.complete(Unit)
        eventually { session.state.historyLoaded }
        assertEquals(session, model.chat.sessions.value[ref])
        assertEquals("Article title\nhttps://example.com/article", session.draft.value)
        assertEquals(before, session.attachmentDraft.value)
        assertEquals(mapping, model.chat.bots.value.chats[ref])
        assertTrue(gateway.calls("submitPrompt").isEmpty())
    }

    private fun scout(canonical: BotSession? = null) = RosterBot(
        gatewayId = "g1", gatewayName = "Test gateway",
        profile = ProfileSummary("scout", "Scout", false, null, null, canonicalSession = canonical),
    )

    @Test
    fun connectedCanonicalBotLandsBeforeEitherRpcReturns() = withModel { gateway, model ->
        model.chat.openSession("g1", "other", "default").join()
        gateway.botOpenGate = CompletableDeferred()
        val resume = CompletableDeferred<Unit>()
        gateway.resumeGate = resume
        val bot = scout(BotSession("root", "tip", null, null, null, null, 1u, 1u))
        val share = sampleShare("known")
        val inbox = ShareInbox().apply { submit(share) }
        model.chat.landShareInBotChat(bot, share, inbox).join()
        val ref = SessionRef("g1", "tip")
        val session = requireNotNull(model.chat.sessions.value[ref])
        assertEquals(bot.id, model.chat.bots.value.chats[ref])
        assertEquals("photo.jpg", session.attachmentDraft.value.items.single().name)
        assertNull(inbox.pending.value)
        assertTrue(gateway.calls("openBotChat").isEmpty())
        assertTrue(gateway.calls("submitPrompt").isEmpty())
        val before = session.attachmentDraft.value
        val mapping = model.chat.bots.value.chats[ref]
        assertNotNull(mapping)
        resume.complete(Unit)
        eventually { session.state.historyLoaded }
        assertEquals(session, model.chat.sessions.value[ref])
        assertEquals("Article title\nhttps://example.com/article", session.draft.value)
        assertEquals(before, session.attachmentDraft.value)
        assertEquals(mapping, model.chat.bots.value.chats[ref])
        assertTrue(gateway.calls("submitPrompt").isEmpty())
    }

    @Test
    fun canonicalProfileConflictKeepsTheShareOutOfTheOtherDraft() = withModel { gateway, model ->
        model.chat.openSession("g1", "tip", "default").join()
        val share = sampleShare("conflict")
        val inbox = ShareInbox().apply { submit(share) }
        val bot = scout(BotSession("tip", null, null, null, null, null, 1u, 1u))
        model.chat.landShareInBotChat(bot, share, inbox).join()
        assertTrue(model.chat.selected.value!!.attachmentDraft.value.items.isEmpty())
        assertEquals(share.id, inbox.pending.value?.id)
        assertTrue(share.stagedFiles.values.single().file.exists())
        assertTrue(gateway.calls("openBotChat").isEmpty())
        assertNull(model.chat.lastError.value)
    }

    @Test
    fun shareDuringIntroWaitStaysInDraftAndIntroIsTextOnly() = withModel { gateway, model ->
        val share = sampleShare("during-intro")
        val inbox = ShareInbox().apply { submit(share) }
        val bot = scout()
        val opening = model.chat.launchOpenBotChat(bot, kickoff = true)
        eventually { model.chat.botTasks.chatOpens[bot.id]?.ready?.isCompleted == true }
        model.chat.landShareInBotChat(bot, share, inbox).join()
        val session = requireNotNull(model.chat.selected.value)
        assertTrue(gateway.calls("submitPrompt").isEmpty())
        assertEquals("photo.jpg", session.attachmentDraft.value.items.single().name)
        opening.join()
        assertEquals(listOf("submitPrompt botchat-scout ${BotRules.kickoffText}"), gateway.calls("submitPrompt"))
        assertEquals(listOf(0), gateway.submittedAttachmentCounts)
        assertEquals("photo.jpg", session.attachmentDraft.value.items.single().name)
        assertEquals(share.payload.composerText, session.draft.value)
        assertTrue(share.stagedFiles.values.single().file.exists())
    }

    @Test
    fun shareJoinsTapWithoutStealingFocusOrSendingIntro() = withModel { gateway, model ->
        val gate = CompletableDeferred<Unit>()
        gateway.botOpenGate = gate
        gateway.botChatUntitled = true
        val tap = model.chat.launchOpenBotChat(scout())
        eventually { gateway.calls("openBotChat").size == 1 }
        val share = sampleShare("join-tap")
        val inbox = ShareInbox().apply { submit(share) }
        val landing = model.chat.landShareInBotChat(scout(), share, inbox)
        eventually { inbox.pending.value?.openingBot == true }
        model.chat.openSession("g1", "other", "default").join()
        gate.complete(Unit)
        landing.join()
        tap.join()
        assertEquals("other", model.chat.selected.value?.ref?.sessionId)
        val target = model.chat.sessions.value.getValue(SessionRef("g1", "botchat-scout"))
        assertEquals("photo.jpg", target.attachmentDraft.value.items.single().name)
        assertEquals(1, gateway.calls("openBotChat").size)
        assertTrue(gateway.calls("submitPrompt").isEmpty())
    }

    @Test
    fun tapJoiningShareSelectsTheResolvedSession() = withModel { gateway, model ->
        val gate = CompletableDeferred<Unit>()
        gateway.botOpenGate = gate
        val share = sampleShare("join-share")
        val inbox = ShareInbox().apply { submit(share) }
        val landing = model.chat.landShareInBotChat(scout(), share, inbox)
        eventually { gateway.calls("openBotChat").size == 1 }
        model.chat.openSession("g1", "other", "default").join()
        val tap = model.chat.launchOpenBotChat(scout())
        eventually { model.chat.rail.railPreferences.value.selectedBot == scout().id }
        gate.complete(Unit)
        tap.join()
        landing.join()
        val target = requireNotNull(model.chat.selected.value)
        assertEquals("botchat-scout", target.ref.sessionId)
        assertEquals(1, target.attachmentDraft.value.items.size)
        assertEquals(1, gateway.calls("openBotChat").size)
        assertTrue(gateway.calls("submitPrompt").isEmpty())
    }

    @Test
    fun shareJoiningConflictingTapCannotAdoptOrMapAnotherProfile() = withModel { gateway, model ->
        model.chat.openSession("g1", "botchat-scout", "default").join()
        val gate = CompletableDeferred<Unit>()
        gateway.botOpenGate = gate
        val tap = model.chat.launchOpenBotChat(scout())
        eventually { gateway.calls("openBotChat").size == 1 }
        val share = sampleShare("join-conflict")
        val inbox = ShareInbox().apply { submit(share) }
        val landing = model.chat.landShareInBotChat(scout(), share, inbox)
        eventually { inbox.pending.value?.openingBot == true }
        gate.complete(Unit)
        landing.join()
        tap.join()
        val session = requireNotNull(model.chat.selected.value)
        assertNull(model.chat.bots.value.chats[session.ref])
        assertTrue(session.attachmentDraft.value.items.isEmpty())
        assertNotNull(inbox.pending.value?.openError)
        assertTrue(share.stagedFiles.values.single().file.exists())
    }

    @Test
    fun unreachableBotOnlyReportsInThePicker() = withModel { _, model ->
        val share = sampleShare("offline")
        val inbox = ShareInbox().apply { submit(share) }
        val before = model.chat.rail.railPreferences.value.selectedBot
        model.chat.landShareInBotChat(scout().copy(reachable = false), share, inbox).join()
        assertEquals(before, model.chat.rail.railPreferences.value.selectedBot)
        assertNull(model.chat.lastError.value)
        assertNotNull(inbox.pending.value?.openError)
    }

    @Test
    fun failedBotOpenKeepsFilesForRetryWithoutCompatKickoff() = withModel { gateway, model ->
        val share = sampleShare("retry")
        val inbox = ShareInbox().apply { submit(share) }
        gateway.failBotOpen = true
        model.chat.landShareInBotChat(scout(), share, inbox).join()
        val retry = requireNotNull(inbox.pending.value)
        assertEquals(share.id, retry.id)
        assertFalse(retry.openingBot)
        assertNotNull(retry.openError)
        assertTrue(retry.stagedFiles.values.single().file.exists())
        gateway.failBotOpen = false
        gateway.botChatUntitled = true
        model.chat.landShareInBotChat(scout(), retry, inbox).join()
        assertNull(inbox.pending.value)
        assertEquals(1, model.chat.selected.value!!.attachmentDraft.value.items.size)
        assertTrue(gateway.calls("submitPrompt").isEmpty())
    }

    @Test
    fun navigatingDuringOpenLeavesShareInBotDraft() = withModel { gateway, model ->
        val share = sampleShare("navigate")
        val inbox = ShareInbox().apply { submit(share) }
        val gate = CompletableDeferred<Unit>()
        gateway.botOpenGate = gate
        gateway.botChatUntitled = true
        val job = model.chat.landShareInBotChat(scout(), share, inbox)
        eventually { gateway.calls("openBotChat").isNotEmpty() }
        model.chat.openSession("g1", "other", "scout").join()
        gate.complete(Unit)
        job.join()
        val other = requireNotNull(model.chat.selected.value)
        assertEquals("other", other.ref.sessionId)
        assertTrue(other.attachmentDraft.value.items.isEmpty())
        val target = requireNotNull(model.chat.sessions.value[SessionRef("g1", "botchat-scout")])
        assertEquals("photo.jpg", target.attachmentDraft.value.items.single().name)
        assertTrue(target.shareLandedNotice.value)
        assertNull(inbox.pending.value)
        assertTrue(gateway.calls("submitPrompt").isEmpty())
    }

    @Test
    fun shareInboxSubmitConsumeDiscardAnd24hTtlManageCachedFiles() {
        val clock = AtomicLong(1_000L)
        val inbox = ShareInbox(clockMs = { clock.get() })
        val dir1 = temp.newFolder("share-1")
        val f1 = File(dir1, "a.txt").apply { writeText("one") }
        val payload = prepareSharePayload(
            listOf(RawShareItem(id = "a", filename = "a.txt", mimeType = "text/plain", sizeBytes = 3u)),
            0u,
        )
        val share1 = PendingShare(
            id = "s1",
            payload = payload,
            stagedFiles = mapOf("a" to LocalChatAttachment("a.txt", "text/plain", f1)),
            stagingDir = dir1,
        )
        inbox.submit(share1)
        assertEquals("s1", inbox.pending.value?.id)

        // Consuming transfers ownership without deleting files
        val consumed = inbox.consume("s1")
        assertEquals("s1", consumed?.id)
        assertNull(inbox.pending.value)
        assertTrue(f1.exists())

        // Discarding deletes cached files
        val dir2 = temp.newFolder("share-2")
        val f2 = File(dir2, "b.txt").apply { writeText("two") }
        val share2 = PendingShare(
            id = "s2",
            payload = payload,
            stagedFiles = mapOf("a" to LocalChatAttachment("b.txt", "text/plain", f2)),
            stagingDir = dir2,
        )
        inbox.submit(share2)
        inbox.discard("s2")
        assertNull(inbox.pending.value)
        assertFalse(f2.exists())

        // Expiring past 24h TTL discards files and returns null on consume
        val dir3 = temp.newFolder("share-3")
        val f3 = File(dir3, "c.txt").apply { writeText("three") }
        val share3 = PendingShare(
            id = "s3",
            payload = payload,
            stagedFiles = mapOf("a" to LocalChatAttachment("c.txt", "text/plain", f3)),
            stagingDir = dir3,
        )
        inbox.submit(share3)
        clock.addAndGet(ShareInbox.DEFAULT_TTL_MS)
        assertNull("Expired share must not be consumed", inbox.consume("s3"))
        assertNull(inbox.pending.value)
        assertFalse("Expired share files must be deleted", f3.exists())

        // evictIfExpired also clears and deletes files
        val dir4 = temp.newFolder("share-4")
        val f4 = File(dir4, "d.txt").apply { writeText("four") }
        inbox.submit(
            PendingShare(
                id = "s4",
                payload = payload,
                stagedFiles = mapOf("a" to LocalChatAttachment("d.txt", "text/plain", f4)),
                stagingDir = dir4,
            ),
        )
        clock.addAndGet(ShareInbox.DEFAULT_TTL_MS + 1L)
        inbox.evictIfExpired()
        assertNull(inbox.pending.value)
        assertFalse(f4.exists())
    }
}
