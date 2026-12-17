package tech.route.angelos.android.model

import tech.route.angelos.android.core.ApprovalPrompt
import tech.route.angelos.android.core.ClarifyPrompt
import tech.route.angelos.android.core.ClarifyQuestion
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.PromptNoticeBoard
import tech.route.angelos.android.core.PromptNoticeTone
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SudoPrompt
import tech.route.angelos.android.core.TranscriptMessage
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** Answering an approval or a clarify from the chat: once, with what was picked, and visibly when it fails. */
class PromptAnswersTest {
    @get:Rule
    val directory = TemporaryFolder()

    private val ref = SessionRef("g1", "s1")

    private fun approval(id: String, choices: List<String> = listOf("once", "session", "always", "deny")) =
        SessionEvent.ApprovalRequested(ApprovalPrompt(id, 1, "rm -rf build", "Clean the build", choices, false))

    private fun clarify(id: String, questions: List<ClarifyQuestion>, batch: Boolean = false) =
        SessionEvent.ClarifyRequested(ClarifyPrompt(id, questions, batch, emptyMap(), false))

    private fun Env.entry(id: String) = model.chat.sessions.value.getValue(ref).transcript.value.entries.single { it.id == id }

    private fun Env.answers() = model.chat.sessions.value.getValue(ref).promptAnswers.value

    @Test
    fun anApprovalGoesOnceWithTheChosenChoiceAndThenReadsAsAnswered() = withEnv { env ->
        env.model.apply(BridgeEvent.Session(ref, approval("p1")))
        val request = env.entry("approval-p1") as ApprovalRequest
        val gate = CompletableDeferred<Unit>()
        env.fake.gate = gate

        val first = env.model.chat.respondApproval(request, "session")
        env.eventually { env.fake.approvals.isNotEmpty() }
        // A second tap while the first answer is on its way sends nothing.
        env.model.chat.respondApproval(request, "session").join()
        env.model.chat.respondApproval(request, "deny").join()
        assertEquals(PromptAnswer.Sending("session"), env.answers()["approval-p1"])

        gate.complete(Unit)
        first.join()
        assertEquals(listOf("g1 s1 p1 session"), env.fake.approvals)
        assertEquals("session", (env.entry("approval-p1") as ApprovalRequest).resolution)
        assertNull(env.answers()["approval-p1"])

        // An answered card is not answered again.
        env.model.chat.respondApproval(request, "once").join()
        assertEquals(1, env.fake.approvals.size)
    }

    @Test
    fun replacementReenablesTheRowAndStaleAnswersHaveNoRetry() = withEnv { env ->
        val chat = env.model.chat
        env.model.apply(BridgeEvent.Session(ref, approval("p1")))
        val old = env.entry("approval-p1") as ApprovalRequest
        val gate = CompletableDeferred<Unit>()
        env.fake.gate = gate
        val sending = chat.respondApproval(old, "once")
        env.eventually { env.fake.approvals.size == 1 }
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.ApprovalRequested(
            ApprovalPrompt("p1", 2, "new command", "", listOf("once", "deny"), false),
        )))
        env.model.apply(BridgeEvent.Session(ref, approval("p1")))
        fun current() = chat.sessions.value.getValue(ref).transcript.value.entries.filterIsInstance<ApprovalRequest>().single()
        assertEquals("new command", current().command)
        assertEquals(2L, current().executionGeneration)
        assertTrue(env.answers().isEmpty())
        gate.complete(Unit)
        sending.join()
        assertTrue(current().isPendingRequest)
        assertEquals(NotificationAnswer.Stale, chat.answerApprovalFromNotification(ref, "p1", "once", 1L).await())
        assertEquals(NotificationAnswer.Stale, chat.answerApprovalFromNotification(ref, "p1", "once", null).await())
        assertEquals(listOf(1L), env.fake.generations)
        chat.clearError()
        val message = "This request changed. Review it again."
        env.fake.fail = HermesException.StalePrompt(message)
        chat.respondApproval(current(), "once").join()
        assertEquals(message, chat.lastError.value)
        assertTrue(env.answers().isEmpty())
        assertTrue(current().isPendingRequest)
        env.fake.fail = null
        chat.respondApproval(current(), "deny").join()
        assertEquals(listOf(1L, 2L, 2L), env.fake.generations)
        assertEquals("deny", current().resolution)
    }

    @Test
    fun aFailedAnswerStaysOnTheCardAndCanBeSentAgain() = withEnv { env ->
        env.model.apply(BridgeEvent.Session(ref, approval("p2", listOf("once", "deny"))))
        val request = env.entry("approval-p2") as ApprovalRequest
        env.fake.fail = HermesException.Timeout("approval.respond")

        env.model.chat.respondApproval(request, "once").join()
        val failed = env.answers()["approval-p2"] as PromptAnswer.Failed
        assertEquals("once", failed.choice)
        assertTrue(failed.message.isNotBlank())
        // Still waiting: the card keeps its buttons, and the error is the card's, not a banner.
        assertNull((env.entry("approval-p2") as ApprovalRequest).resolution)
        assertNull(env.model.chat.lastError.value)

        env.fake.fail = null
        env.model.chat.respondApproval(request, failed.choice!!).join()
        assertEquals("once", (env.entry("approval-p2") as ApprovalRequest).resolution)
        assertNull(env.answers()["approval-p2"])
    }

    @Test
    fun aPromptSettledElsewhereIgnoresALateTap() = withEnv { env ->
        env.model.apply(BridgeEvent.Session(ref, approval("p3")))
        val request = env.entry("approval-p3") as ApprovalRequest
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.PromptSettled("p3")))
        env.model.chat.respondApproval(request, "once").join()
        assertTrue(env.fake.approvals.isEmpty())
        assertEquals(ApprovalRequest.SETTLED, (env.entry("approval-p3") as ApprovalRequest).resolution)
    }

    @Test
    fun aClarifySendsItsAnswersOnceOrIsSkipped() = withEnv { env ->
        val questions = listOf(
            ClarifyQuestion("region", "Which region?", listOf("eu", "us"), false),
            ClarifyQuestion("note", "Anything else?", emptyList(), false),
        )
        env.model.apply(BridgeEvent.Session(ref, clarify("c1", questions, batch = true)))
        val request = env.entry("clarify-c1") as ClarifyRequest
        val gate = CompletableDeferred<Unit>()
        env.fake.gate = gate
        val answers = mapOf("region" to "eu", "note" to "Keep the cache")
        val first = env.model.chat.respondClarify(request, answers)
        env.eventually { env.fake.clarifies.isNotEmpty() }
        env.model.chat.respondClarify(request, answers).join()
        gate.complete(Unit)
        first.join()
        assertEquals(listOf("g1 s1 c1 $answers"), env.fake.clarifies)
        assertEquals(ClarifyRequest.Resolution.Submitted(answers), (env.entry("clarify-c1") as ClarifyRequest).resolution)

        env.model.apply(BridgeEvent.Session(ref, clarify("c2", questions.take(1))))
        env.model.chat.respondClarify(env.entry("clarify-c2") as ClarifyRequest, null).join()
        assertEquals("g1 s1 c2 null", env.fake.clarifies.last())
        assertEquals(ClarifyRequest.Resolution.Cancelled, (env.entry("clarify-c2") as ClarifyRequest).resolution)
    }

    @Test
    fun aPromptInAChatOffScreenIsOneNoticeUntilItSettles() = withEnv { env ->
        // From the gateway's events to the toast's notices.
        val board = PromptNoticeBoard()
        fun notices(visible: Set<SessionRef>) = ChatPromptNotices.notices(board, env.model.chat.openPrompts.value, visible)
        env.model.apply(BridgeEvent.Session(ref, approval("p1")))
        env.eventually { env.model.chat.openPrompts.value.isNotEmpty() }
        assertTrue("the open chat answers in its card", notices(setOf(ref)).isEmpty())
        val first = notices(emptySet()).single()
        assertEquals(ref, first.ref)
        assertEquals("approval-p1", first.rowId)
        assertEquals(PromptNoticeTone.WARNING, first.notice.tone)

        // A replay (reconnect) of the same request keeps one notice, as it was.
        env.model.apply(BridgeEvent.Session(ref, approval("p1")))
        assertEquals(listOf(first), notices(emptySet()))

        // A newer generation replaces it: still one.
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.ApprovalRequested(
            ApprovalPrompt("p1", 2, "new command", "", listOf("once", "deny"), false),
        )))
        env.eventually { env.model.chat.openPrompts.value.single().entries.any { (it as? ApprovalRequest)?.executionGeneration == 2L } }
        val replaced = notices(emptySet()).single()
        assertEquals(2L, replaced.notice.executionGeneration)
        assertTrue(replaced.notice.identity != first.notice.identity)

        env.model.apply(BridgeEvent.Session(ref, SessionEvent.SudoRequested(SudoPrompt("r1", "apt upgrade", false))))
        env.eventually { env.model.chat.openPrompts.value.single().secureInput != null }
        val both = notices(emptySet())
        assertEquals(listOf(PromptNoticeTone.DANGER, PromptNoticeTone.WARNING), both.map { it.notice.tone })
        assertEquals("secure-r1", both.first().rowId)

        env.model.apply(BridgeEvent.Session(ref, SessionEvent.PromptSettled("p1")))
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.PromptSettled("r1")))
        env.eventually { env.model.chat.openPrompts.value.isEmpty() }
        assertTrue(notices(emptySet()).isEmpty())
    }

    // MARK: - Harness

    private class Env(val fake: PromptGateway, val model: AppModel) {
        suspend fun eventually(condition: () -> Boolean) {
            repeat(400) {
                if (condition()) return
                delay(5)
            }
            assertTrue("timed out", condition())
        }
    }

    private fun withEnv(block: suspend (Env) -> Unit) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                val core = HermesClient(manager)
                val fake = PromptGateway(core)
                val model = AppModel(
                    manager = manager,
                    client = fake,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    hostResolver = { emptyArray() },
                )
                val env = Env(fake, model)
                try {
                    withTimeout(10_000) {
                        model.addGateway(remoteGateway("g1", "wss://gw.example/api/ws"))
                        env.eventually { model.stateFor("g1") == ConnectionState.Connected }
                        model.chat.openSession("g1", "s1", "default", "Chat").join()
                        env.eventually { model.chat.sessions.value[ref]?.state?.historyLoaded == true }
                        block(env)
                    }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }

    private class PromptGateway(core: HermesClientInterface) : HermesClientInterface by core {
        val approvals = mutableListOf<String>()
        val generations = mutableListOf<Long?>()
        val clarifies = mutableListOf<String>()
        var gate: CompletableDeferred<Unit>? = null
        var fail: Exception? = null

        override fun setListener(listener: GatewayListener) = Unit
        override fun hasRestAccess(gatewayId: String): Boolean = true
        override suspend fun connect(gatewayId: String) = Unit
        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit
        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot = SessionSnapshot(
            sessionId, sessionId, profile ?: "default", false, 1L, 1L, 0u,
            emptyList<TranscriptMessage>(), emptyList(), emptySessionInfo,
        )

        override suspend fun respondApproval(gatewayId: String, sessionId: String, promptId: String, choice: String, executionGeneration: Long?): String {
            generations += executionGeneration
            approvals += "$gatewayId $sessionId $promptId $choice"
            gate?.await()
            fail?.let { throw it }
            return "resolved"
        }

        override suspend fun respondClarify(gatewayId: String, sessionId: String, requestId: String, answers: Map<String, String>?) {
            clarifies += "$gatewayId $sessionId $requestId $answers"
            gate?.await()
            fail?.let { throw it }
        }
    }
}
