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
import tech.route.angelos.android.core.SecretPrompt
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SudoPrompt
import tech.route.angelos.android.core.TranscriptMessage
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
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
 * Sudo / secret answers as the sheet shows them, and approvals answered from a notification: the
 * same guards as the chat's own card (stale, settled, one answer at a time).
 */
class PromptAnswersFollowupTest {
    @get:Rule
    val directory = TemporaryFolder()

    private val ref = SessionRef("g1", "s1")

    // MARK: - Sudo and secret answers

    @Test
    fun aSecureAnswerIsSendingWhileOnItsWayAndASecondOneIsNotSent() = withEnv { env ->
        val request = env.sudo("r1")
        val gate = CompletableDeferred<Unit>()
        env.fake.gate = gate
        val first = env.model.chat.launchRespondSecureInput(request, "hunter2")
        env.eventually("on its way") { env.model.chat.secureInputAnswers.value["r1"] is PromptAnswer.Sending }
        env.model.chat.launchRespondSecureInput(request, "again").join()
        gate.complete(Unit)
        first.join()
        assertEquals(listOf("sudo r1 hunter2"), env.fake.answers)
        assertNull(env.model.chat.secureInputAnswers.value["r1"])
        assertNull(env.model.chat.presentedSecureInput)
    }

    @Test
    fun aFailedSecureAnswerKeepsThePromptAndSaysWhy() = withEnv { env ->
        val request = env.secret("r2")
        env.fake.failure = HermesException.Connection("socket closed")
        env.model.chat.launchRespondSecureInput(request, "sk-123").join()
        val failed = env.model.chat.secureInputAnswers.value["r2"] as PromptAnswer.Failed
        assertTrue(failed.message, failed.message.contains("socket closed"))
        assertFalse("the value is never in the failure", failed.message.contains("sk-123"))
        assertEquals("Could not send secret: ${failed.message}", env.model.chat.lastError.value)
        assertEquals("r2", env.model.chat.presentedSecureInput?.requestId)

        // Cancel answers "" and closes it.
        env.fake.failure = null
        env.model.chat.launchRespondSecureInput(request, "").join()
        assertEquals("secret r2 ", env.fake.answers.last())
        assertNull(env.model.chat.secureInputAnswers.value["r2"])
        assertNull(env.model.chat.presentedSecureInput)
    }

    @Test
    fun aWithdrawnSecurePromptForgetsItsFailure() = withEnv { env ->
        val request = env.sudo("r3")
        env.fake.failure = HermesException.Connection("down")
        env.model.chat.launchRespondSecureInput(request, "pw").join()
        assertTrue(env.model.chat.secureInputAnswers.value["r3"] is PromptAnswer.Failed)
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.PromptSettled("r3")))
        assertNull(env.model.chat.presentedSecureInput)
        assertNull(env.model.chat.secureInputAnswers.value["r3"])
    }

    // MARK: - Approvals from a notification

    @Test
    fun aNotificationCarriesTheApprovalsChoiceIdsOnly() = withEnv { env ->
        env.model.setAppActive(false)
        env.approval("p1", command = "rm -rf build", choices = listOf("once", "session", "always", "deny"))
        val payload = env.deliverer.delivered.single()
        assertEquals(PromptKind.Approval, payload.kind)
        assertEquals(listOf("once", "session", "always", "deny"), payload.choices)

        env.model.apply(BridgeEvent.Session(ref, SessionEvent.SudoRequested(SudoPrompt("r9", "apt update", false))))
        assertEquals(emptyList<String>(), env.deliverer.delivered.last().choices)
    }

    @Test
    fun answeringFromTheNotificationSendsTheChoiceOnceAndWithdrawsIt() = withEnv { env ->
        env.model.setAppActive(false)
        env.approval("p1", choices = listOf("once", "session", "deny"))
        val gate = CompletableDeferred<Unit>()
        env.fake.gate = gate
        val first = env.model.chat.answerApprovalFromNotification(ref, "p1", "session", 1L)
        env.eventually("on its way") { env.fake.answers.isNotEmpty() }
        // A second tap while the first is on its way sends nothing.
        assertEquals(NotificationAnswer.InFlight, env.model.chat.answerApprovalFromNotification(ref, "p1", "deny", 1L).await())
        gate.complete(Unit)
        assertEquals(NotificationAnswer.Sent("session"), first.await())
        assertEquals(listOf("approval p1 session"), env.fake.answers)
        assertTrue(AppNotificationFormatter.notificationIdentifier(ref, "p1") in env.deliverer.withdrawn)
        val card = env.model.chat.sessions.value.getValue(ref).state.entries.single { it.id == "approval-p1" } as ApprovalRequest
        assertEquals("session", card.resolution)

        // Answered: a later tap is stale and sends nothing.
        assertEquals(NotificationAnswer.Stale, env.model.chat.answerApprovalFromNotification(ref, "p1", "once", 1L).await())
        assertEquals(1, env.fake.answers.size)
    }

    @Test
    fun aSettledUnknownOrForeignChoiceIsStaleAndSendsNothing() = withEnv { env ->
        env.model.setAppActive(false)
        env.approval("p1", choices = listOf("once", "deny"))
        // Not one of the gateway's choices for this request.
        assertEquals(NotificationAnswer.Stale, env.model.chat.answerApprovalFromNotification(ref, "p1", "always", 1L).await())
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.PromptSettled("p1")))
        assertEquals(NotificationAnswer.Stale, env.model.chat.answerApprovalFromNotification(ref, "p1", "once", 1L).await())
        // A session this process never opened (the app was restarted), and an unknown request.
        assertEquals(NotificationAnswer.Unknown, env.model.chat.answerApprovalFromNotification(SessionRef("g1", "gone"), "p1", "once", 1L).await())
        assertEquals(NotificationAnswer.Stale, env.model.chat.answerApprovalFromNotification(ref, "nope", "once", 1L).await())
        // Clarify is not answered from a notification.
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.ClarifyRequested(ClarifyPrompt(
            "c1", listOf(ClarifyQuestion("q", "Go?", listOf("yes"), false)), false, emptyMap(), false,
        ))))
        assertEquals(NotificationAnswer.Stale, env.model.chat.answerApprovalFromNotification(ref, "c1", "yes", 1L).await())
        assertTrue(env.fake.answers.isEmpty())
    }

    @Test
    fun aFailedNotificationAnswerSaysWhyAndCanBeSentAgain() = withEnv { env ->
        env.model.setAppActive(false)
        env.approval("p1")
        env.fake.failure = HermesException.Connection("socket closed")
        val failed = env.model.chat.answerApprovalFromNotification(ref, "p1", "once", 1L).await()
        assertTrue(failed is NotificationAnswer.Failed && failed.message.contains("socket closed"))
        // The chat's card shows the failure too, with Retry.
        assertTrue(env.model.chat.sessions.value.getValue(ref).promptAnswers.value["approval-p1"] is PromptAnswer.Failed)

        env.fake.failure = null
        assertEquals(NotificationAnswer.Sent("once"), env.model.chat.answerApprovalFromNotification(ref, "p1", "once", 1L).await())
    }

    // MARK: - Harness

    private class Env(
        val fake: AnswerGateway,
        val deliverer: Deliverer,
        val model: AppModel,
    ) {
        private val ref = SessionRef("g1", "s1")

        suspend fun eventually(what: String, condition: () -> Boolean) {
            repeat(400) {
                if (condition()) return
                delay(5)
            }
            assertTrue("timed out waiting for $what", condition())
        }

        fun sudo(id: String): SecureInputRequest {
            model.apply(BridgeEvent.Session(ref, SessionEvent.SudoRequested(SudoPrompt(id, "apt update", false))))
            return requireNotNull(model.chat.presentedSecureInput)
        }

        fun secret(id: String): SecureInputRequest {
            model.apply(BridgeEvent.Session(ref, SessionEvent.SecretRequested(SecretPrompt(id, "OPENAI_API_KEY", "Paste the key", false))))
            return requireNotNull(model.chat.presentedSecureInput)
        }

        fun approval(id: String, command: String = "rm -rf build", choices: List<String> = listOf("once", "deny")) {
            model.apply(BridgeEvent.Session(ref, SessionEvent.ApprovalRequested(ApprovalPrompt(id, 1, command, "Clean", choices, false))))
        }
    }

    private class Deliverer : NotificationDelivering {
        val delivered = CopyOnWriteArrayList<UserNotificationPayload>()
        val withdrawn = CopyOnWriteArrayList<String>()
        override fun setActivationHandler(handler: (SessionRef) -> Unit) = Unit
        override fun requestAuthorizationIfNeeded() = Unit
        override suspend fun authorizationStatus() = NotificationAuthorizationStatus.Authorized
        override fun deliver(payload: UserNotificationPayload) {
            delivered += payload
        }
        override fun withdraw(identifiers: List<String>) {
            withdrawn += identifiers
        }
        override fun updateDock(pendingCount: Int, requestAttention: Boolean) = Unit
    }

    private fun withEnv(block: suspend (Env) -> Unit) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                val core = HermesClient(manager)
                val fake = AnswerGateway(core)
                val deliverer = Deliverer()
                val model = AppModel(
                    manager = manager, client = fake, notifications = deliverer,
                    mainDispatcher = dispatcher, ioDispatcher = dispatcher, hostResolver = { emptyArray() },
                )
                val env = Env(fake, deliverer, model)
                try {
                    withTimeout(10_000) {
                        model.addGateway(remoteGateway("g1", "wss://gw.example/api/ws"))
                        env.eventually("connected") { model.stateFor("g1") == ConnectionState.Connected }
                        model.chat.openSession("g1", "s1", "default", "Deploy").join()
                        env.eventually("loaded") { model.chat.sessions.value[ref]?.state?.historyLoaded == true }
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

    private class AnswerGateway(core: HermesClientInterface) : HermesClientInterface by core {
        val answers = CopyOnWriteArrayList<String>()
        @Volatile var gate: CompletableDeferred<Unit>? = null
        @Volatile var failure: Exception? = null

        override fun setListener(listener: GatewayListener) = Unit
        override fun hasRestAccess(gatewayId: String): Boolean = true
        override suspend fun connect(gatewayId: String) = Unit
        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))

        override suspend fun resumeSession(gatewayId: String, sessionId: String, profile: String?, includeMessages: Boolean) =
            SessionSnapshot(sessionId, sessionId, profile ?: "default", false, 1L, 1L, 0u, emptyList<TranscriptMessage>(), emptyList(), emptySessionInfo)

        private suspend fun answer(line: String) {
            answers += line
            gate?.await()
            failure?.let { throw it }
        }

        override suspend fun respondApproval(gatewayId: String, sessionId: String, promptId: String, choice: String, executionGeneration: Long?): String {
            answer("approval $promptId $choice")
            return choice
        }

        override suspend fun respondSudo(gatewayId: String, requestId: String, password: String) = answer("sudo $requestId $password")

        override suspend fun respondSecret(gatewayId: String, requestId: String, value: String) = answer("secret $requestId $value")
    }
}
