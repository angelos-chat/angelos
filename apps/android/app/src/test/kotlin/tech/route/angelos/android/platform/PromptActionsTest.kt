package tech.route.angelos.android.platform

import android.Manifest
import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Intent
import android.os.Looper
import androidx.core.app.NotificationCompat
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.core.ApprovalPrompt
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.AppNotificationFormatter
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.NotificationAnswer
import tech.route.angelos.android.model.PromptKind
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.UserNotificationPayload
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.async
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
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
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Answering an approval from its notification: which actions it offers, what their intents carry,
 * that allowing needs the device unlocked, and how the notification follows the answer.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class PromptActionsTest {
    @get:Rule
    val directory = TemporaryFolder()

    private val context: Application
        get() = ApplicationProvider.getApplicationContext()

    private val ref = SessionRef("g1", "s1")
    private val command = "rm -rf /srv/build"

    private fun payload(
        kind: PromptKind = PromptKind.Approval,
        requestId: String = "p1",
        choices: List<String> = listOf("once", "session", "always", "deny"),
        body: String = "Clean the build: $command",
        session: SessionRef = ref,
    ) = UserNotificationPayload(
        identifier = AppNotificationFormatter.notificationIdentifier(session, requestId),
        threadIdentifier = AppNotificationFormatter.sessionThreadIdentifier(session),
        ref = session,
        requestId = requestId,
        kind = kind,
        title = "Approval Required",
        subtitle = "Deploy · Home",
        body = body,
        sound = true,
        choices = if (kind == PromptKind.Approval) choices else emptyList(),
        executionGeneration = if (kind == PromptKind.Approval) 1L else null,
    )

    private fun build(payload: UserNotificationPayload) =
        AndroidNotificationDeliverer.buildPromptNotification(context, payload, badgeCount = 1)

    private fun titles(notification: Notification) = notification.actions.orEmpty().map { it.title.toString() }

    // MARK: - The actions

    @Test
    fun anApprovalOffersItsFirstAllowingChoiceAndRejectAndOnlyAllowingNeedsUnlock() {
        val notification = build(payload())
        assertEquals(listOf("Allow once", "Reject", "Open"), titles(notification))
        val (approve, reject, _) = notification.actions
        assertTrue("allowing needs the device unlocked", approve.isAuthenticationRequired)
        assertFalse("Reject works from the lock screen", reject.isAuthenticationRequired)
        // The lock screen shows the private notification's public version: no actions there.
        assertEquals(Notification.VISIBILITY_PRIVATE, notification.visibility)
        assertTrue(notification.publicVersion.actions.isNullOrEmpty())
        // The whole command is there to read before allowing it.
        val style = NotificationCompat.MessagingStyle.extractMessagingStyleFromNotification(notification)
        assertTrue(style!!.messages.single().text.toString().contains(command))

        for ((action, choice) in listOf(approve to "once", reject to "deny")) {
            val pending = action.actionIntent
            assertTrue("an immutable PendingIntent", pending.isImmutable)
            val shadow = shadowOf(pending)
            assertTrue(shadow.isBroadcast)
            val intent = shadow.savedIntent
            assertEquals(ComponentName(context, PromptActionReceiver::class.java), intent.component)
            assertEquals(PromptActionReceiver.ACTION_ANSWER_APPROVAL, intent.action)
            val extras = intent.extras!!
            val keys = listOf(
                AndroidNotificationDeliverer.EXTRA_GATEWAY_ID, AndroidNotificationDeliverer.EXTRA_SESSION_ID,
                AndroidNotificationDeliverer.EXTRA_REQUEST_ID, PromptActionReceiver.EXTRA_CHOICE,
            )
            assertEquals("ids and generation only", keys.toSet() + PromptActionReceiver.EXTRA_GENERATION, extras.keySet())
            assertEquals(1L, extras.getLong(PromptActionReceiver.EXTRA_GENERATION))
            assertEquals(listOf("g1", "s1", "p1", choice), keys.map { extras.getString(it) })
            assertTrue("never the command", keys.none { "rm -rf" in extras.getString(it).orEmpty() } && "rm -rf" !in intent.toUri(0))
            assertEquals(PromptActionReceiver.PromptAction(ref, "p1", choice, 1L), PromptActionReceiver.PromptAction.from(intent))
        }
        assertTrue("each choice has its own intent", approve.actionIntent != reject.actionIntent)
    }

    @Test
    fun otherKindsAreOpenOnlyAndACommandTooLongToReadWaitsForTheChat() {
        for (kind in listOf(PromptKind.Clarify, PromptKind.Sudo, PromptKind.Secret)) {
            assertEquals("$kind", listOf("Open"), titles(build(payload(kind = kind))))
        }
        assertEquals(listOf("Reject", "Open"), titles(build(payload(body = "Clean: " + "x".repeat(400)))))
        assertEquals(listOf("Allow for session", "Open"), titles(build(payload(choices = listOf("session", "always")))))
        assertEquals(listOf("Reject", "Open"), titles(build(payload(choices = listOf("deny")))))
    }

    @Test
    fun theReceiverIsNotExportedAndIgnoresAnythingButItsOwnIntent() {
        val info = context.packageManager.getReceiverInfo(ComponentName(context, PromptActionReceiver::class.java), 0)
        assertFalse(info.exported)
        assertNull(PromptActionReceiver.PromptAction.from(Intent("other")))
        assertNull(PromptActionReceiver.PromptAction.from(Intent(PromptActionReceiver.ACTION_ANSWER_APPROVAL)))
    }

    // MARK: - Answering

    @Test
    fun aTappedChoiceIsAnsweredOnceThenTheNotificationIsWithdrawn() = withModel { env ->
        env.approval("p1")
        val posted = env.posted("p1")!!
        assertEquals(listOf("Allow once", "Reject", "Open"), titles(posted))

        val gate = CompletableDeferred<Unit>()
        env.gateway.gate = gate
        val answer = async { PromptActionReceiver.handle(env.deliverer, action("p1", "once")) { env.model.chat } }
        env.eventually { env.gateway.approvals.isNotEmpty() }
        // At once it says the answer is on its way, with nothing more to press but Open.
        val sending = env.posted("p1")!!
        assertEquals(listOf("Open"), titles(sending))
        assertEquals("Sending your answer…", lastMessage(sending))
        // A second tap meanwhile sends nothing.
        assertEquals(NotificationAnswer.InFlight, PromptActionReceiver.handle(env.deliverer, action("p1", "deny")) { env.model.chat })
        gate.complete(Unit)
        assertEquals(NotificationAnswer.Sent("once"), answer.await())
        assertEquals(listOf("p1 once"), env.gateway.approvals)
        assertNull("answered, it is withdrawn", env.posted("p1"))

        // Tapped again from a stale copy: nothing is sent, and the notification says why.
        assertEquals(NotificationAnswer.Stale, PromptActionReceiver.handle(env.deliverer, action("p1", "once")) { env.model.chat })
        val stale = env.posted("p1")!!
        assertEquals("This request is no longer waiting.", stale.extras.getCharSequence(Notification.EXTRA_TEXT).toString())
        assertEquals(listOf("Open"), titles(stale))
        assertEquals(AndroidNotificationDeliverer.STALE_NOTICE_TIMEOUT_MS, stale.timeoutAfter)
        assertEquals(1, env.gateway.approvals.size)
    }

    @Test
    fun aSettledRequestIsANoOpWithAnUpdatedNotification() = withModel { env ->
        env.approval("p2")
        env.emit(SessionEvent.PromptSettled("p2"))
        env.eventually { env.posted("p2") == null }
        assertEquals(NotificationAnswer.Stale, PromptActionReceiver.handle(env.deliverer, action("p2", "once")) { env.model.chat })
        assertTrue(env.gateway.approvals.isEmpty())
        assertEquals("This request is no longer waiting.", env.posted("p2")!!.extras.getCharSequence(Notification.EXTRA_TEXT).toString())
    }

    @Test
    fun oldPendingIntentCannotAnswerOrReplaceTheNewNotification() = withModel { env ->
        env.approval("p1")
        val old = env.posted("p1")!!.actions.first().actionIntent
        env.emit(SessionEvent.ApprovalRequested(ApprovalPrompt("p1", 2, "new", "", listOf("once", "deny"), false)))
        env.eventually { env.posted("p1")?.actions?.firstOrNull()?.actionIntent?.let { it != old } == true }
        val fresh = env.posted("p1")!!.actions.first().actionIntent
        val action = PromptActionReceiver.PromptAction.from(shadowOf(old).savedIntent)!!
        assertEquals(1L, action.executionGeneration)
        assertEquals(2L, PromptActionReceiver.PromptAction.from(shadowOf(fresh).savedIntent)!!.executionGeneration)
        assertEquals(NotificationAnswer.Stale, PromptActionReceiver.handle(env.deliverer, action) { env.model.chat })
        assertEquals(fresh, env.posted("p1")!!.actions.first().actionIntent)
        assertTrue(env.gateway.approvals.isEmpty())
    }

    @Test
    fun aFailedAnswerSaysWhyAndOffersTheChoicesAgain() = withModel { env ->
        env.approval("p3")
        env.gateway.failure = HermesException.Connection("socket closed")
        val outcome = PromptActionReceiver.handle(env.deliverer, action("p3", "once")) { env.model.chat }
        assertTrue(outcome is NotificationAnswer.Failed)
        val failed = env.posted("p3")!!
        assertEquals(listOf("Allow once", "Reject", "Open"), titles(failed))
        assertTrue(lastMessage(failed).contains("socket closed"))
        env.gateway.failure = null
        assertEquals(NotificationAnswer.Sent("once"), PromptActionReceiver.handle(env.deliverer, action("p3", "once")) { env.model.chat })
        assertNull(env.posted("p3"))
    }

    @Test
    fun aChatThisProcessDoesNotHaveAsksToOpenIt() = withModel { env ->
        val other = SessionRef("g1", "elsewhere")
        env.deliverer.deliver(payload(requestId = "p9", session = other))
        assertEquals(NotificationAnswer.Unknown, PromptActionReceiver.handle(env.deliverer, PromptActionReceiver.PromptAction(other, "p9", "once", 1L)) { env.model.chat })
        val notice = env.posted("p9", other)!!
        assertEquals("Open the chat to answer.", notice.extras.getCharSequence(Notification.EXTRA_TEXT).toString())
        assertEquals(listOf("Open"), titles(notice))
        assertTrue(env.gateway.approvals.isEmpty())
    }

    /** The real path: the notification's PendingIntent, the manifest receiver and the app's own model (just started). */
    @Test
    fun theActionsBroadcastReachesTheReceiverThroughTheApp() {
        shadowOf(context).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val app = context as HermesApplication
        val other = SessionRef("g1", "restarted")
        val payload = payload(requestId = "p7", session = other)
        app.notifications.deliver(payload)
        val nm = shadowOf(context.getSystemService(NotificationManager::class.java))
        val approve = nm.getNotification(payload.identifier, AndroidNotificationDeliverer.NOTIFICATION_ID_PROMPT).actions.first()
        approve.actionIntent.send()
        val deadline = System.currentTimeMillis() + 10_000
        fun text() = nm.getNotification(payload.identifier, AndroidNotificationDeliverer.NOTIFICATION_ID_PROMPT)
            ?.extras?.getCharSequence(Notification.EXTRA_TEXT)?.toString()
        while (text() != "Open the chat to answer." && System.currentTimeMillis() < deadline) {
            shadowOf(Looper.getMainLooper()).idle()
            Thread.sleep(10)
        }
        assertEquals("Open the chat to answer.", text())
    }

    // MARK: - Harness

    private fun action(requestId: String, choice: String) = PromptActionReceiver.PromptAction(ref, requestId, choice, 1L)

    private fun lastMessage(notification: Notification): String =
        NotificationCompat.MessagingStyle.extractMessagingStyleFromNotification(notification)!!.messages.last().text.toString()

    private inner class Env(val gateway: ApprovalGateway, val deliverer: AndroidNotificationDeliverer, val model: AppModel) {
        private val manager = shadowOf(context.getSystemService(NotificationManager::class.java))

        fun posted(requestId: String, session: SessionRef = ref): Notification? =
            manager.getNotification(AppNotificationFormatter.notificationIdentifier(session, requestId), AndroidNotificationDeliverer.NOTIFICATION_ID_PROMPT)

        fun emit(event: SessionEvent) = gateway.emit(ref, event)

        suspend fun approval(id: String) {
            emit(SessionEvent.ApprovalRequested(ApprovalPrompt(id, 1, command, "Clean the build", listOf("once", "session", "always", "deny"), false)))
            eventually { posted(id) != null }
            assertNotNull("delivered", posted(id))
        }

        suspend fun eventually(condition: () -> Boolean) {
            repeat(400) {
                if (condition()) return
                delay(5)
            }
            assertTrue("timed out", condition())
        }
    }

    private fun withModel(block: suspend kotlinx.coroutines.CoroutineScope.(Env) -> Unit) {
        shadowOf(context).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher: CoroutineDispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                val core = HermesClient(manager)
                val gateway = ApprovalGateway(core)
                val deliverer = AndroidNotificationDeliverer(context)
                val model = AppModel(
                    manager = manager, client = gateway, notifications = deliverer,
                    mainDispatcher = dispatcher, ioDispatcher = dispatcher, hostResolver = { emptyArray() },
                )
                try {
                    withTimeout(15_000) {
                        model.addGateway(tech.route.angelos.android.core.GatewayConfig(
                            id = "g1", name = "Home", endpoint = "wss://gw.example/api/ws", authToken = null,
                            operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                            sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                            runsOnThisMac = false,
                        ))
                        model.connections.first { it["g1"] == ConnectionState.Connected }
                        // Connected, so the open reads the history before it returns.
                        model.chat.openSession("g1", "s1", "default", "Deploy").join()
                        model.chat.sessions.first { it[ref]?.transcript?.value?.loading == false }
                        // In the background, a waiting request is notified.
                        model.setAppActive(false)
                        block(Env(gateway, deliverer, model))
                    }
                } finally {
                    gateway.gate?.complete(Unit)
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }

    private class ApprovalGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var events: GatewayListener
        val approvals = CopyOnWriteArrayList<String>()
        @Volatile var gate: CompletableDeferred<Unit>? = null
        @Volatile var failure: Exception? = null

        override fun setListener(listener: GatewayListener) {
            events = listener
        }

        fun emit(ref: SessionRef, event: SessionEvent) = events.onSessionEvent(ref.gatewayId, ref.sessionId, event)
        override fun hasRestAccess(gatewayId: String): Boolean = true
        override suspend fun connect(gatewayId: String) = Unit
        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))

        override suspend fun resumeSession(gatewayId: String, sessionId: String, profile: String?, includeMessages: Boolean) =
            SessionSnapshot(
                sessionId, sessionId, profile ?: "default", false, 1L, 1L, 0u, emptyList<TranscriptMessage>(), emptyList(),
                SessionInfoUpdate(null, null, null, null, null, null, null, null, "Deploy", null, null, null),
            )

        override suspend fun respondApproval(gatewayId: String, sessionId: String, promptId: String, choice: String, executionGeneration: Long?): String {
            approvals += "$promptId $choice"
            gate?.await()
            failure?.let { throw it }
            return choice
        }
    }
}
