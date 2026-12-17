package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubmitReceipt
import tech.route.angelos.android.core.SudoPrompt
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.TranscriptMessage
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * A cold start puts back the chat that was on screen and each chat's unsent text, from the chat
 * cache's sealed storage (`ANDROID-PLAN` §3.4, "Process death"). Each `appProcess` is one process
 * over the same registry and [disk]; a second one is a cold start.
 */
class ChatRestoreTest {
    @get:Rule
    val directory = TemporaryFolder()

    private val disk = InMemoryChatCacheStore()
    private val store = ControlledStore(disk)
    private val a = SessionRef("g1", "a")
    private val b = SessionRef("g1", "b")

    @Test
    fun aColdStartReopensTheChatThatWasOnScreenWithItsUnsentText() {
        appProcess { _, model ->
            val session = openAndSettle(model, a)
            model.chat.editDraft(session, "half a thought").join()
            eventually { savedRestore().contains("half a thought") }
        }
        appProcess { gateway, model ->
            eventually { model.chat.selected.value?.ref == a }
            val session = model.chat.selected.value!!
            eventually { session.draft.value == "half a thought" }
            // The chat reads its history as any opened chat does: no tab, no second screen.
            eventually { gateway.resumed.contains("a") }
            assertEquals("work", session.profile)
        }
    }

    @Test
    fun aChatLeftForTheListIsNotReopenedButItsTextStaysForWhenItIs() {
        appProcess { _, model ->
            val session = openAndSettle(model, a)
            model.chat.editDraft(session, "for later").join()
            model.chat.showRecent().join()
            // The write that still named the chat is not the last one: wait for the one that does not.
            eventually { savedRestore().contains("for later") && !savedRestore().contains("\"focus\"") }
        }
        appProcess { _, model ->
            warmUp(model)
            // Back on the list when it was left, so it comes back on the list.
            delay(100)
            assertNull(model.chat.selected.value)
            model.chat.openSession("g1", "a", "work", "Plan").join()
            eventually { model.chat.sessions.value[a]?.draft?.value == "for later" }
        }
    }

    @Test
    fun theTextOfAChatNotOpenedYetTravelsWithEveryWriteAndSurvivesAnotherColdStart() {
        appProcess { _, model ->
            val first = openAndSettle(model, a)
            val second = openAndSettle(model, b)
            model.chat.editDraft(first, "waiting in a").join()
            model.chat.editDraft(second, "waiting in b").join()
            eventually { savedRestore().contains("waiting in a") && savedRestore().contains("waiting in b") }
        }
        // Only b comes back (it was on screen); a is not opened this run, and b's edit writes the copy again.
        appProcess { _, model ->
            eventually { model.chat.selected.value?.ref == b }
            val session = model.chat.selected.value!!
            eventually { session.draft.value == "waiting in b" }
            model.chat.editDraft(session, "waiting in b, edited").join()
            eventually { savedRestore().contains("waiting in b, edited") }
            assertTrue("the text of the chat nobody opened is still in it", savedRestore().contains("waiting in a"))
        }
        appProcess { _, model ->
            eventually { model.chat.selected.value?.ref == b }
            model.chat.openSession("g1", "a", "work").join()
            eventually { model.chat.sessions.value[a]?.draft?.value == "waiting in a" }
        }
    }

    @Test
    fun aNewChatThatWasNeverSentKeepsItsComposerToo() {
        var created = ""
        appProcess { _, model ->
            warmUp(model)
            model.chat.newSession("g1", profile = "work", select = true).join()
            val session = model.chat.selected.value!!
            created = session.ref.sessionId
            model.chat.editDraft(session, "first words").join()
            eventually { savedRestore().contains("first words") }
        }
        appProcess { _, model ->
            eventually { model.chat.selected.value?.ref == SessionRef("g1", created) }
            eventually { model.chat.selected.value?.draft?.value == "first words" }
        }
    }

    @Test
    fun sendingClearsTheSavedTextAtOnceNotAfterTheWriteDelay() {
        // The delay is far longer than the test: only a write that does not wait can pass.
        appProcess(writeDelayMs = 60_000) { gateway, model ->
            val session = openAndSettle(model, a)
            model.chat.editDraft(session, "Ship it").join()
            model.onBackground()
            eventually { savedRestore().contains("Ship it") }
            model.onForeground()

            model.chat.send(session).join()
            assertEquals(listOf("Ship it"), gateway.submitted)
            assertEquals("", session.draft.value)
            eventually { !savedRestore().contains("Ship it") }
        }
        appProcess { _, model ->
            eventually { model.chat.selected.value?.ref == a }
            delay(100)
            assertEquals("a sent message is not typed again", "", model.chat.selected.value!!.draft.value)
        }
    }

    @Test
    fun aFailedSendKeepsTheText() {
        appProcess { gateway, model ->
            val session = openAndSettle(model, a)
            gateway.submitFailure = IllegalStateException("gateway said no")
            model.chat.editDraft(session, "still mine").join()
            model.chat.send(session).join()
            assertEquals("still mine", session.draft.value)
            eventually { savedRestore().contains("still mine") }
        }
    }

    @Test
    fun clearingTheTextOrDiscardingTheChatForgetsIt() {
        appProcess(writeDelayMs = 60_000) { _, model ->
            val first = openAndSettle(model, a)
            val second = openAndSettle(model, b)
            model.chat.editDraft(first, "typed in a").join()
            model.chat.editDraft(second, "typed in b").join()
            model.onBackground()
            eventually { savedRestore().contains("typed in a") && savedRestore().contains("typed in b") }
            model.onForeground()

            model.chat.editDraft(first, "").join()
            eventually { !savedRestore().contains("typed in a") }
            assertTrue(savedRestore().contains("typed in b"))

            model.chat.delete(model.chat.target(b, "work", "Notes"))
            eventually { !savedRestore().contains("typed in b") }
        }
        appProcess { _, model ->
            warmUp(model)
            delay(100)
            assertTrue(model.chat.sessions.value.values.none { it.draft.value.isNotEmpty() })
        }
    }

    @Test
    fun textBelongsToItsOwnChatGatewayAndProfile() {
        val sameIdOnAnotherGateway = SessionRef("g2", "a")
        appProcess(secondGateway = true) { _, model ->
            val first = openAndSettle(model, a)
            val second = openAndSettle(model, b)
            val third = openAndSettle(model, sameIdOnAnotherGateway)
            model.chat.editDraft(first, "g1 a").join()
            model.chat.editDraft(second, "g1 b").join()
            model.chat.editDraft(third, "g2 a").join()
            eventually { listOf("g1 a", "g1 b", "g2 a").all { savedRestore().contains(it) } }
        }
        appProcess(secondGateway = true) { _, model ->
            eventually { model.chat.selected.value?.ref == sameIdOnAnotherGateway }
            eventually { model.chat.selected.value?.draft?.value == "g2 a" }
            model.chat.openSession("g1", "a", "work").join()
            eventually { model.chat.sessions.value[a]?.draft?.value == "g1 a" }
            model.chat.openSession("g1", "b", "work").join()
            eventually { model.chat.sessions.value[b]?.draft?.value == "g1 b" }
            assertEquals("g2 a", model.chat.sessions.value[sameIdOnAnotherGateway]?.draft?.value)
        }
    }

    @Test
    fun anEditedAddressOrARemovedGatewayTakesItsChatsAndTextWithIt() {
        appProcess(secondGateway = true) { _, model ->
            val first = openAndSettle(model, a)
            val other = openAndSettle(model, SessionRef("g2", "a"))
            model.chat.editDraft(first, "on the old server").join()
            model.chat.editDraft(other, "on a gateway to remove").join()
            eventually { savedRestore().contains("on the old server") && savedRestore().contains("on a gateway to remove") }

            model.removeGateway("g2")
            eventually { !savedRestore().contains("on a gateway to remove") }

            // Pointed at another server: its chats are not these.
            val before = model.gateways.value.single { it.id == "g1" }
            model.updateGateway(before.copy(endpoint = "ws://127.0.0.1:2/api/ws", authToken = null))
            eventually { !savedRestore().contains("on the old server") }
        }
        appProcess { _, model ->
            warmUp(model)
            delay(100)
            assertNull(model.chat.selected.value)
            assertTrue(model.chat.sessions.value.isEmpty())
        }
    }

    @Test
    fun aSlowReadNeverOverwritesWhatThisRunHasDoneSince() {
        appProcess { _, model ->
            val first = openAndSettle(model, a)
            val second = openAndSettle(model, b)
            model.chat.editDraft(first, "old text in a").join()
            model.chat.editDraft(second, "old text in b").join()
            eventually { savedRestore().contains("old text in a") && savedRestore().contains("old text in b") }
        }
        // The copy is still being read (a locked Keystore, a busy disk) while the user acts.
        store.holdRestoreRead()
        appProcess { _, model ->
            eventually { store.restoreReadHeld }
            model.chat.openSession("g1", "b", "work").join()
            val session = model.chat.selected.value!!
            model.chat.editDraft(session, "typed meanwhile").join()

            store.releaseRestoreRead()
            // Let the late copy land and be applied.
            eventually { store.restoreReads.get() >= 2 }
            delay(150)
            assertEquals("the screen the user chose stays", b, model.chat.selected.value?.ref)
            assertEquals("a fresh edit is newer than the copy", "typed meanwhile", session.draft.value)
            // The text of a chat nothing touched this run still comes back when it is opened.
            model.chat.openSession("g1", "a", "work").join()
            eventually { model.chat.sessions.value[a]?.draft?.value == "old text in a" }
            eventually { savedRestore().contains("typed meanwhile") && savedRestore().contains("old text in a") }
            assertFalse("old text in b" in savedRestore())
        }
    }

    @Test
    fun aSlowReadDoesNotPullTheUserBackIntoAChatTheyLeft() {
        appProcess { _, model ->
            val session = openAndSettle(model, a)
            model.chat.editDraft(session, "left behind").join()
            eventually { savedRestore().contains("left behind") }
        }
        store.holdRestoreRead()
        appProcess { _, model ->
            eventually { store.restoreReadHeld }
            model.chat.showRecent().join()
            store.releaseRestoreRead()
            eventually { store.restoreReads.get() >= 2 }
            delay(150)
            assertNull("the list the user is on stays", model.chat.selected.value)
        }
    }

    @Test
    fun anUnavailableStoreNeverStopsAChatFromWorking() {
        store.unavailable = true
        appProcess { gateway, model ->
            val session = openAndSettle(model, a)
            model.chat.editDraft(session, "no storage today").join()
            model.chat.send(session).join()
            assertEquals(listOf("no storage today"), gateway.submitted)
            assertEquals("", session.draft.value)
            model.chat.editDraft(session, "typed again").join()
            model.onBackground()
            delay(100)
            assertEquals("typed again", session.draft.value)
            assertTrue("nothing could be kept, and nothing failed", disk.slots.isEmpty())
        }
    }

    @Test
    fun anAppProcessWithNoScreenKeepsTheFocusForWhenTheAppIsShownAndDoesNotOpenIt() {
        appProcess { _, model ->
            val session = openAndSettle(model, a)
            model.chat.editDraft(session, "kept for later").join()
            eventually { savedRestore().contains("kept for later") }
        }
        // The service started the process (a reboot, a restart after the system reclaimed it): no screen.
        appProcess(onScreen = false) { _, model ->
            warmUp(model)
            eventually { store.restoreReads.get() >= 2 }
            delay(150)
            assertNull("nothing is opened, read or withdrawn on a screen nobody is looking at", model.chat.selected.value)
            assertTrue("and nothing saved is lost for it", savedRestore().contains("kept for later"))
            model.onForeground()
            eventually { model.chat.selected.value?.ref == a }
            eventually { model.chat.selected.value?.draft?.value == "kept for later" }
        }
    }

    @Test
    fun secretsAttachmentsAndApprovalsAreNeverWritten() {
        val secret = "hunter2-sudo-password"
        appProcess { gateway, model ->
            val session = openAndSettle(model, a)
            session.outgoing.items += AttachmentEntry().apply {
                local = LocalChatAttachment("payroll-2026.pdf", "application/pdf", directory.newFile("payroll-2026.pdf"), bytes = 1)
                stage = ChatAttachmentChip.Stage.Ready
            }
            session.outgoing.publish()
            model.chat.editDraft(session, "see the file").join()

            model.apply(BridgeEvent.Session(a, SessionEvent.SudoRequested(SudoPrompt("srq-1", "sudo ls", false))))
            model.chat.respondSecureInput(requireNotNull(model.chat.presentedSecureInput), secret)
            assertEquals(listOf(secret), gateway.sudoAnswers)
            model.chat.editDraft(session, "see the file, thanks").join()
            eventually { savedRestore().contains("see the file, thanks") }

            val everything = disk.slots.values.joinToString("\n") { String(it, Charsets.UTF_8) }
            assertFalse("a sudo password is never kept", secret in everything)
            assertFalse("an attached file is never kept", "payroll-2026" in everything)
            assertFalse("srq-1" in savedRestore())
        }
    }

    // MARK: - Harness

    private fun savedRestore(): String = disk.slots[RESTORE]?.let { String(it, Charsets.UTF_8) }.orEmpty()

    private suspend fun warmUp(model: AppModel) {
        model.chat.recent.first { it["g1"]?.rows?.size == 3 && it["g1"]?.loading == false }
    }

    private suspend fun openAndSettle(model: AppModel, chat: SessionRef): ChatSession {
        model.gateways.first { gateways -> gateways.any { it.id == chat.gatewayId } }
        eventually { model.stateFor(chat.gatewayId) == ConnectionState.Connected }
        model.chat.openSession(chat.gatewayId, chat.sessionId, "work").join()
        val session = model.chat.sessions.value.getValue(chat)
        session.transcript.first { it.entries.isNotEmpty() && !it.loading && !it.cached }
        return session
    }

    private suspend fun eventually(condition: () -> Boolean) {
        repeat(600) {
            if (condition()) return
            delay(5)
        }
        assertTrue("Condition was not met before timeout", condition())
    }

    /**
     * One app process over the shared registry and [disk]. [onScreen] says whether the Activity
     * started it (`AppModel.onForeground`) or only a service did.
     */
    private fun appProcess(
        onScreen: Boolean = true,
        writeDelayMs: Long = 0,
        secondGateway: Boolean = false,
        configure: RestoreGateway.() -> Unit = {},
        block: suspend (RestoreGateway, AppModel) -> Unit,
    ) {
        val main = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        // The cache's lane and the model's own reads must not share a thread: a held read must not freeze the model.
        val io = Executors.newFixedThreadPool(4).asCoroutineDispatcher()
        try {
            runBlocking(main) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                if (manager.listGateways().none { it.id == "g1" }) manager.addGateway(remoteGateway("g1", ENDPOINT))
                if (secondGateway && manager.listGateways().none { it.id == "g2" }) {
                    manager.addGateway(remoteGateway("g2", "ws://127.0.0.1:3/api/ws"))
                }
                val core = HermesClient(manager)
                val gateway = RestoreGateway(core).apply(configure)
                val model = AppModel(
                    manager, gateway, mainDispatcher = main, ioDispatcher = io,
                    chatCacheStore = store, chatCacheLimits = ChatCacheLimits(writeDelayMs = writeDelayMs),
                )
                try {
                    if (onScreen) model.onForeground() else model.setAppActive(false)
                    withTimeout(10_000) { block(gateway, model) }
                } finally {
                    store.releaseRestoreRead()
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        } finally {
            main.close()
            io.close()
        }
    }

    /** The store the app model sees: its restore read can be held, and the whole store can fail. */
    private class ControlledStore(private val inner: ChatCacheStore) : ChatCacheStore by inner {
        @Volatile var unavailable = false
        @Volatile private var hold: CountDownLatch? = null
        @Volatile var restoreReadHeld = false
            private set

        /** The restore reads that have finished, over every process of the test. */
        val restoreReads = AtomicInteger()

        fun holdRestoreRead() {
            restoreReadHeld = false
            hold = CountDownLatch(1)
        }

        fun releaseRestoreRead() {
            hold?.countDown()
        }

        override fun read(slot: String): ByteArray? {
            if (unavailable) throw IllegalStateException("the Keystore is locked")
            if (slot == RESTORE) {
                hold?.let {
                    restoreReadHeld = true
                    it.await()
                }
            }
            return inner.read(slot).also { if (slot == RESTORE) restoreReads.incrementAndGet() }
        }

        override fun write(slot: String, value: ByteArray): Boolean {
            if (unavailable) throw IllegalStateException("the Keystore is locked")
            return inner.write(slot, value)
        }
    }

    private inner class RestoreGateway(core: HermesClientInterface) : HermesClientInterface by core {
        val submitted = CopyOnWriteArrayList<String>()
        val resumed = CopyOnWriteArrayList<String>()
        val sudoAnswers = CopyOnWriteArrayList<String>()
        @Volatile var submitFailure: Exception? = null
        private val created = AtomicInteger()

        override fun setListener(listener: GatewayListener) = Unit

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) = Unit

        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = listOf(PROFILE)

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(PROFILE, listOf(row("a", "Plan", 300u), row("b", "Notes", 200u), row("c", "Old idea", 100u)), null))

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot {
            resumed += sessionId
            return snapshot(sessionId, profile ?: "work", history)
        }

        override suspend fun createSession(gatewayId: String, profile: String?, options: CreateSessionOptions): SessionSnapshot =
            snapshot("new-${created.incrementAndGet()}", profile ?: "work", emptyList())

        override suspend fun submitPrompt(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            text: String,
            attachments: List<PromptAttachment>,
        ): SubmitReceipt {
            submitFailure?.let { throw it }
            submitted += text
            return SubmitReceipt("admission", "queued", "submission", 1)
        }

        override suspend fun respondSudo(gatewayId: String, requestId: String, password: String) {
            sudoAnswers += password
        }

        override suspend fun deleteSession(gatewayId: String, sessionId: String, profile: String?): SessionEditOutcome =
            SessionEditOutcome(sessionId, null, null, null, listOf(sessionId), false)

        override suspend fun setSessionUnread(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            unread: Boolean,
        ): SessionEditOutcome = SessionEditOutcome(sessionId, 1, null, null, emptyList(), false)

        private fun snapshot(sessionId: String, profile: String, messages: List<TranscriptMessage>) = SessionSnapshot(
            sessionId, sessionId, profile, false, 1, 1, messages.size.toUInt(), messages, emptyList(),
            emptySessionInfo.copy(title = "Plan"),
        )
    }

    private companion object {
        /** The chat cache's slot for the chat on screen and the unsent text ([ChatCache.RESTORE_SLOT]). */
        const val RESTORE = "restore"
        const val ENDPOINT = "ws://127.0.0.1:1/api/ws"
        val PROFILE = ProfileSummary("work", null, true, null, null)

        val history = listOf(
            TranscriptMessage("user", "Plan the release", null, null, null, null, 1.0, 1, null),
            TranscriptMessage("assistant", "Here it is", null, null, null, null, 2.0, 2, null),
        )

        fun row(id: String, title: String, updated: ULong) =
            SessionSummary(id, "work", title, updated, 100u, 2u, false, "about $id", null, "gui")
    }
}
