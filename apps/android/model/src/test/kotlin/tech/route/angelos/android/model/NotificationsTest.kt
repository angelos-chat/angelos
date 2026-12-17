package tech.route.angelos.android.model

import tech.route.angelos.android.core.SessionSummary

import tech.route.angelos.android.core.ApprovalPrompt
import tech.route.angelos.android.core.ClarifyPrompt
import tech.route.angelos.android.core.ClarifyQuestion
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SecretPrompt
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SudoPrompt
import tech.route.angelos.android.core.TranscriptMessage
import java.util.concurrent.Executors
import kotlinx.coroutines.CoroutineDispatcher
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
 * JVM port of `apps/ios/AngelosTests/NotificationsTests.swift`.
 */
class NotificationsTest {
    @get:Rule
    val directory = TemporaryFolder()

    data class DockUpdate(val pendingCount: Int, val requestAttention: Boolean)

    private class RecordingNotificationDeliverer : NotificationDelivering {
        var authRequests = 0
            private set
        val delivered = mutableListOf<UserNotificationPayload>()
        val withdrawn = mutableListOf<List<String>>()
        val dockUpdates = mutableListOf<DockUpdate>()
        var status: NotificationAuthorizationStatus = NotificationAuthorizationStatus.Authorized
        private var handler: ((SessionRef) -> Unit)? = null

        override fun setActivationHandler(handler: (SessionRef) -> Unit) {
            this.handler = handler
        }

        override fun requestAuthorizationIfNeeded() {
            authRequests += 1
        }

        override suspend fun authorizationStatus(): NotificationAuthorizationStatus = status

        override fun deliver(payload: UserNotificationPayload) {
            delivered += payload
        }

        val replies = mutableListOf<ReplyNotification>()
        val withdrawnReplies = mutableListOf<SessionRef>()

        override fun deliverReply(notification: ReplyNotification) {
            replies += notification
        }

        override fun withdrawReplies(refs: List<SessionRef>) {
            withdrawnReplies += refs
        }

        override fun withdraw(identifiers: List<String>) {
            if (identifiers.isEmpty()) return
            withdrawn += identifiers
        }

        override fun updateDock(pendingCount: Int, requestAttention: Boolean) {
            dockUpdates += DockUpdate(pendingCount, requestAttention)
        }

        fun simulateClick(ref: SessionRef) {
            handler?.invoke(ref)
        }

        val allWithdrawnIds: List<String>
            get() = withdrawn.flatten()
    }

    private fun approval(
        id: String,
        command: String = "rm -rf build",
        description: String = "Clean build",
        replayed: Boolean = false,
    ) = ApprovalPrompt(
        promptId = id,
        executionGeneration = 1L,
        command = command,
        description = description,
        choices = listOf("once", "deny"),
        replayed = replayed,
    )

    private fun clarify(
        id: String,
        questions: List<String> = listOf("Which target?"),
        replayed: Boolean = false,
    ): ClarifyPrompt {
        val qs = questions.mapIndexed { index, q ->
            ClarifyQuestion(qid = "q$index", question = q, choices = emptyList(), multiSelect = false)
        }
        return ClarifyPrompt(
            requestId = id,
            questions = qs,
            batch = false,
            answers = emptyMap(),
            replayed = replayed,
        )
    }

    private fun sudo(
        id: String,
        command: String = "apt update",
        replayed: Boolean = false,
    ) = SudoPrompt(requestId = id, command = command, replayed = replayed)

    private fun secret(
        id: String,
        envVar: String = "OPENAI_API_KEY",
        prompt: String = "Enter API key",
        replayed: Boolean = false,
    ) = SecretPrompt(requestId = id, envVar = envVar, prompt = prompt, replayed = replayed)

    // MARK: - Triggers & Delivery

    @Test
    fun testWaitingRequestsNotifyAndBounceDockWhenAppIsInactive() = withEnv { env ->
        env.addAndConnect()
        val ref = SessionRef("g1", "s1")
        env.model.chat.openSession("g1", "s1", "default", "Deploy").join()
        env.model.setAppActive(false)

        env.model.apply(BridgeEvent.Session(ref, SessionEvent.ApprovalRequested(approval("a1"))))
        env.model.apply(
            BridgeEvent.Session(
                ref,
                SessionEvent.ClarifyRequested(clarify("c1", questions = listOf("Pick region", "Confirm backup"))),
            ),
        )
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.SudoRequested(sudo("su1"))))
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.SecretRequested(secret("sec1"))))

        assertEquals(4, env.deliverer.delivered.size)
        assertEquals(
            listOf(
                "Approval Required",
                "Question from Hermes",
                "Administrator Password Required",
                "Secret Required: OPENAI_API_KEY",
            ),
            env.deliverer.delivered.map { it.title },
        )
        assertEquals("Deploy · Work", env.deliverer.delivered[0].subtitle)
        assertEquals("Approval needed in Deploy", env.deliverer.delivered[0].body)
        assertEquals(true, env.deliverer.delivered[0].sound)
        assertEquals("Pick region (+1 more)", env.deliverer.delivered[1].body)
        assertEquals("Password requested by Deploy", env.deliverer.delivered[2].body)
        assertEquals("Enter API key", env.deliverer.delivered[3].body)

        assertEquals(listOf(1, 2, 3, 4), env.deliverer.dockUpdates.map { it.pendingCount })
        assertEquals(listOf(true, true, true, true), env.deliverer.dockUpdates.map { it.requestAttention })
        assertNull(
            "on-screen session shows the card/sheet directly when returning to app",
            env.model.promptBanner.value,
        )
        // Permission is requested lazily on first delivery, not on model startup.
        assertTrue(env.deliverer.authRequests >= 1)
    }

    @Test
    fun testApprovalAndSudoNotificationsNeverLeakCommandOrSecrets() = withEnv { env ->
        env.addAndConnect()
        val ref = SessionRef("g1", "s1")
        env.model.chat.openSession("g1", "s1", "default", "Deploy").join()
        env.model.setAppActive(false)

        val secretCmd = """curl -u alice:s3cr3t -H "Authorization:Bearer tok999" -H "X-API-Key: k-secret" "https://x.test?a=1&token=qtok" --password "p w d" INVITE=hermes-p2p-v1:topsecret"""
        env.model.apply(
            BridgeEvent.Session(
                ref,
                SessionEvent.ApprovalRequested(approval("a-sec", command = secretCmd, description = "Run $secretCmd")),
            ),
        )
        env.model.apply(
            BridgeEvent.Session(
                ref,
                SessionEvent.SudoRequested(sudo("su-sec", command = secretCmd)),
            ),
        )

        assertEquals(2, env.deliverer.delivered.size)
        assertEquals("Approval needed in Deploy", env.deliverer.delivered[0].body)
        assertEquals("Password requested by Deploy", env.deliverer.delivered[1].body)
        for (payload in env.deliverer.delivered) {
            val all = "${payload.title} ${payload.subtitle} ${payload.body}"
            for (needle in listOf("s3cr3t", "tok999", "k-secret", "qtok", "p w d", "hermes-p2p-v1", "topsecret", "curl")) {
                assertFalse("must not leak '$needle' in '$all'", all.contains(needle))
            }
        }
    }

    @Test
    fun testReplayedPromptsDoNotNotifyOrBounceButUpdateDockBadge() = withEnv { env ->
        env.addAndConnect()
        val ref = SessionRef("g1", "s1")
        env.model.chat.openSession("g1", "s1", "default", "Reconnect").join()
        env.model.setAppActive(false)

        env.model.apply(BridgeEvent.Session(ref, SessionEvent.ApprovalRequested(approval("a1", replayed = true))))
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.ClarifyRequested(clarify("c1", replayed = true))))
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.SudoRequested(sudo("su1", replayed = true))))
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.SecretRequested(secret("sec1", replayed = true))))

        assertEquals(emptyList<UserNotificationPayload>(), env.deliverer.delivered)
        assertNull(env.model.promptBanner.value)
        assertEquals(4, env.deliverer.dockUpdates.lastOrNull()?.pendingCount)
        assertTrue(env.deliverer.dockUpdates.all { !it.requestAttention })
    }

    @Test
    fun testActiveOnScreenSessionSuppressesNotificationAlertAndBanner() = withEnv { env ->
        env.addAndConnect()
        val ref = SessionRef("g1", "s1")
        env.model.chat.openSession("g1", "s1", "default", "Focused").join()
        env.model.setAppActive(true)

        env.model.apply(BridgeEvent.Session(ref, SessionEvent.ApprovalRequested(approval("a1"))))
        assertEquals(emptyList<UserNotificationPayload>(), env.deliverer.delivered)
        assertNull(env.model.promptBanner.value)
        assertEquals(1, env.deliverer.dockUpdates.lastOrNull()?.pendingCount)
        assertEquals(false, env.deliverer.dockUpdates.lastOrNull()?.requestAttention)
    }

    @Test
    fun testActiveOffScreenSessionAlertsAndShowsClickableInAppBanner() = withEnv { env ->
        env.addAndConnect()
        val s2 = SessionRef("g1", "s2")
        env.model.chat.openSession("g1", "s1", "default", "Current").join()
        env.model.chat.openSession("g1", "s2", "default", "Worker").join()
        env.model.chat.openSession("g1", "s1", "default", "Current").join()
        env.model.setAppActive(true)

        env.model.apply(
            BridgeEvent.Session(
                s2,
                SessionEvent.ClarifyRequested(clarify("c1", questions = listOf("Run migrations?"))),
            ),
        )

        assertEquals(1, env.deliverer.delivered.size)
        assertEquals(s2, env.deliverer.delivered[0].ref)
        assertEquals(false, env.deliverer.dockUpdates.lastOrNull()?.requestAttention)

        val banner = env.model.promptBanner.value
        assertNotNull(banner)
        requireNotNull(banner)
        assertEquals(PromptKind.Clarify, banner.kind)
        assertEquals(s2, banner.ref)
        assertEquals("Question in “Worker” — Run migrations?", banner.displayMessage)

        // Opening the banner navigates to s2, clears the banner & delivered notification, and preserves badge count until answered.
        env.model.openPromptBanner(banner).join()
        assertEquals(s2, env.model.chat.selected.value?.ref)
        assertNull(env.model.promptBanner.value)
        assertTrue(
            env.deliverer.allWithdrawnIds.contains(
                AppNotificationFormatter.notificationIdentifier(s2, "c1"),
            ),
        )
        assertEquals(1, env.model.totalPendingNotificationCount)
    }

    // MARK: - Withdrawal & Cleanup

    @Test
    fun testAnsweringAndSettlingPromptsWithdrawsNotificationsAndClearsDockBadge() = withEnv { env ->
        env.addAndConnect()
        val s1 = env.openReady("g1", "s1", "One")
        val s2 = env.openReady("g1", "s2", "Two")
        env.model.setAppActive(false)

        val aPrompt = approval("a1")
        val cPrompt = clarify("c1")
        val suPrompt = sudo("su1")
        env.model.apply(BridgeEvent.Session(s2, SessionEvent.ApprovalRequested(aPrompt)))
        env.model.apply(BridgeEvent.Session(s2, SessionEvent.ClarifyRequested(cPrompt)))
        env.model.apply(BridgeEvent.Session(s2, SessionEvent.SudoRequested(suPrompt)))
        env.model.apply(BridgeEvent.Session(s1, SessionEvent.SecretRequested(secret("sec1"))))
        assertEquals(4, env.deliverer.dockUpdates.lastOrNull()?.pendingCount)

        // Approval resolved
        env.model.chat.respondApproval(
            ApprovalRequest(s2, "a1", "rm -rf build", "Clean", listOf("once", "deny"), executionGeneration = 1),
            choice = "once",
        ).join()
        env.eventually("approval resolved") { env.model.totalPendingNotificationCount == 3 }
        assertTrue(
            env.deliverer.allWithdrawnIds.contains(
                AppNotificationFormatter.notificationIdentifier(s2, "a1"),
            ),
        )

        // Clarify resolved
        env.model.chat.respondClarify(
            ClarifyRequest(s2, "c1", cPrompt.questions, batch = false, locked = emptyMap()),
            answers = mapOf("q0" to "yes"),
        ).join()
        env.eventually("clarify resolved") { env.model.totalPendingNotificationCount == 2 }
        assertTrue(
            env.deliverer.allWithdrawnIds.contains(
                AppNotificationFormatter.notificationIdentifier(s2, "c1"),
            ),
        )

        // Sudo answered
        env.model.chat.respondSecureInput(
            SecureInputRequest(s2, "su1", SecureInputRequest.Kind.Sudo("apt update")),
            value = "pw",
        )
        assertEquals(1, env.model.totalPendingNotificationCount)
        assertTrue(
            env.deliverer.allWithdrawnIds.contains(
                AppNotificationFormatter.notificationIdentifier(s2, "su1"),
            ),
        )

        // External settle clears final prompt & banner & sets badge to 0
        env.model.apply(BridgeEvent.Session(s1, SessionEvent.PromptSettled("sec1")))
        assertTrue(
            env.deliverer.allWithdrawnIds.contains(
                AppNotificationFormatter.notificationIdentifier(s1, "sec1"),
            ),
        )
        assertNull(env.model.promptBanner.value)
        assertEquals(0, env.deliverer.dockUpdates.lastOrNull()?.pendingCount)
    }

    @Test
    fun testClosingTabRemovingGatewayAndSnapshotReconcileWithdrawNotifications() = withEnv { env ->
        env.addAndConnect("g1")
        env.addAndConnect("g2")
        val s1 = SessionRef("g1", "s1")
        val s2 = SessionRef("g2", "s2")
        env.model.chat.openSession("g1", "s1", "default", "G1").join()
        env.model.chat.openSession("g2", "s2", "default", "G2").join()
        env.model.setAppActive(false)

        env.model.apply(BridgeEvent.Session(s1, SessionEvent.ApprovalRequested(approval("a1"))))
        env.model.apply(BridgeEvent.Session(s2, SessionEvent.SecretRequested(secret("sec2"))))
        assertEquals(2, env.model.totalPendingNotificationCount)

        // Closing s1 session withdraws a1 & drops badge to 1.
        env.model.chat.closeSession(s1)
        assertTrue(
            env.deliverer.allWithdrawnIds.contains(
                AppNotificationFormatter.notificationIdentifier(s1, "a1"),
            ),
        )
        assertEquals(1, env.deliverer.dockUpdates.lastOrNull()?.pendingCount)

        // Removing g2 withdraws sec2 & drops badge to 0.
        env.model.removeGateway("g2")
        assertTrue(
            env.deliverer.allWithdrawnIds.contains(
                AppNotificationFormatter.notificationIdentifier(s2, "sec2"),
            ),
        )
        assertEquals(0, env.deliverer.dockUpdates.lastOrNull()?.pendingCount)

        // Snapshot load on resume reconciles away stale tracked prompts.
        val s3 = SessionRef("g1", "s3")
        env.model.chat.openSession("g1", "s3", "default", "S3").join()
        env.eventually("initial resume finished") { env.model.chat.sessions.value[s3]?.state?.historyLoaded == true }
        env.model.apply(BridgeEvent.Session(s3, SessionEvent.ApprovalRequested(approval("a3"))))
        assertEquals(1, env.deliverer.dockUpdates.lastOrNull()?.pendingCount)
        env.fake.waiting = listOf(SessionEvent.ApprovalRequested(approval("a3", replayed = true)))
        env.model.chat.resync(s3)
        assertTrue(AppNotificationFormatter.notificationIdentifier(s3, "a3") !in env.deliverer.allWithdrawnIds)
        // The reload replaced the rows: the card the gateway still lists is back and can be answered.
        assertTrue(
            env.model.chat.sessions.value[s3]!!.state.entries
                .any { it is ApprovalRequest && it.promptId == "a3" && it.isPendingRequest },
        )
        assertEquals(1, env.deliverer.dockUpdates.lastOrNull()?.pendingCount)
        env.fake.waiting = emptyList()
        env.model.chat.resync(s3)
        assertTrue(
            env.deliverer.allWithdrawnIds.contains(
                AppNotificationFormatter.notificationIdentifier(s3, "a3"),
            ),
        )
        assertEquals(0, env.deliverer.dockUpdates.lastOrNull()?.pendingCount)
    }

    @Test
    fun testDuplicateAndInterruptedTurnDoNotDoubleNotify() = withEnv { env ->
        env.addAndConnect()
        val ref = SessionRef("g1", "s1")
        env.model.chat.openSession("g1", "s1", "default", "Chat").join()
        env.model.setAppActive(false)

        env.model.apply(BridgeEvent.Session(ref, SessionEvent.ApprovalRequested(approval("dup"))))
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.ApprovalRequested(approval("dup"))))
        assertEquals(1, env.deliverer.delivered.size)

        // Interrupted turn suppresses notifications for late prompts arriving during wind-down.
        env.model.chat.interrupt(ref)
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.SudoRequested(sudo("late-su"))))
        assertEquals(1, env.deliverer.delivered.size)
    }

    @Test
    fun testNotificationClickFocusesExistingOrUnopenedSessionAndClearsBanner() = withEnv { env ->
        env.addAndConnect()
        val target = SessionRef("g1", "target")
        env.model.chat.openSession("g1", "other", "default", "Other").join()
        env.model.setAppActive(true)

        env.deliverer.simulateClick(target)
        env.eventually("target selected") { env.model.chat.selected.value?.ref == target }
        assertEquals(target, env.model.chat.selected.value?.ref)
    }

    // MARK: - Preferences

    @Test
    fun testNotificationPreferencesPersistAndToggleDeliveryAndDock() = withEnv { env ->
        env.addAndConnect()
        // Android requests POST_NOTIFICATIONS lazily on first notification delivery, not eagerly on launch.
        assertEquals(0, env.deliverer.authRequests)

        val ref = SessionRef("g1", "s1")
        env.model.chat.openSession("g1", "s1", "default", "Pref").join()
        env.model.setAppActive(false)

        // Sound off delivers silently, and first delivery triggers the lazy permission request.
        env.model.setNotificationSoundEnabled(false)
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.ApprovalRequested(approval("p1"))))
        assertEquals(1, env.deliverer.authRequests)
        assertEquals(false, env.deliverer.delivered.lastOrNull()?.sound)

        // Disabling notifications withdraws existing alerts and skips new deliveries.
        env.model.setNotificationsEnabled(false)
        assertTrue(
            env.deliverer.allWithdrawnIds.contains(
                AppNotificationFormatter.notificationIdentifier(ref, "p1"),
            ),
        )
        env.model.apply(BridgeEvent.Session(ref, SessionEvent.ClarifyRequested(clarify("p2"))))
        assertEquals(1, env.deliverer.delivered.size)

        // Disabling badge sets count to 0; re-enabling restores current pending count (2).
        env.model.setDockBadgeEnabled(false)
        assertEquals(0, env.deliverer.dockUpdates.lastOrNull()?.pendingCount)
        env.model.setDockBadgeEnabled(true)
        assertEquals(2, env.deliverer.dockUpdates.lastOrNull()?.pendingCount)

        // Reloading model with the same preferences store restores persisted preferences.
        val reloaded = AppModel(
            manager = env.manager,
            client = env.fake,
            preferences = env.preferences,
            notifications = RecordingNotificationDeliverer(),
            mainDispatcher = env.dispatcher,
            ioDispatcher = env.dispatcher,
            hostResolver = { emptyArray() },
        )
        try {
            assertEquals(
                NotificationPreferences(enabled = false, soundEnabled = false, dockBadgeEnabled = true),
                reloaded.notificationPreferences.value,
            )
        } finally {
            reloaded.close()
        }
    }

    private fun listed(id: String, title: String, unread: Boolean, running: Boolean = false, updatedAt: ULong = 10uL, source: String? = null) =
        SessionSummary(
            sessionId = id, profile = "default", title = title, updatedAt = updatedAt, startedAt = 1uL,
            messageCount = 2u, running = running, preview = null, model = null, source = source,
            chatName = if (source != null) "Family" else null, unread = unread,
        )

    @Test
    fun testFinishedRepliesInListedChatsNotifyWhileTheAppIsClosedAndGoWhenRead() = withEnv { env ->
        env.fake.sidebarSessions = listOf(listed("a", "Deploy", unread = false), listed("b", "Old news", unread = true))
        env.fake.sidebarMessaging = listOf(listed("tg", "Dinner plans", unread = false, source = "telegram"))
        env.addAndConnect()
        env.model.chat.refresh("g1").join()
        // The first list is the baseline: what was unread before stays in Needs you.
        assertEquals(emptyList<ReplyNotification>(), env.deliverer.replies)

        env.model.setAppActive(false)
        env.fake.sidebarSessions = listOf(listed("a", "Deploy", unread = true, running = true, updatedAt = 11uL), listed("b", "Old news", unread = true))
        env.model.chat.refresh("g1").join()
        assertEquals("a turn still running is not a finished reply", emptyList<ReplyNotification>(), env.deliverer.replies)

        env.fake.sidebarSessions = listOf(listed("a", "Deploy", unread = true, updatedAt = 12uL), listed("b", "Old news", unread = true))
        env.fake.sidebarMessaging = listOf(listed("tg", "Dinner plans", unread = true, updatedAt = 12uL, source = "telegram"))
        env.model.chat.refresh("g1").join()
        assertEquals(listOf("Deploy", "Dinner plans"), env.deliverer.replies.map { it.title })
        assertEquals("Hermes replied", env.deliverer.replies[0].body)
        assertEquals("Work", env.deliverer.replies[0].subtitle)
        assertEquals("New message", env.deliverer.replies[1].body)
        assertEquals("Telegram · Family · Work", env.deliverer.replies[1].subtitle)

        // Read elsewhere (the gateway lists it read): its notification goes.
        env.fake.sidebarSessions = listOf(listed("a", "Deploy", unread = false, updatedAt = 12uL), listed("b", "Old news", unread = true))
        env.model.chat.refresh("g1").join()
        assertEquals(listOf(SessionRef("g1", "a")), env.deliverer.withdrawnReplies)

        // Replies off: nothing more is posted.
        env.model.setReplyNotificationsEnabled(false)
        env.fake.sidebarSessions = listOf(listed("a", "Deploy", unread = true, updatedAt = 13uL))
        env.model.chat.refresh("g1").join()
        assertEquals(2, env.deliverer.replies.size)
        assertEquals("turning replies off withdraws the one still up", SessionRef("g1", "tg"), env.deliverer.withdrawnReplies.last())
    }

    @Test
    fun testStayConnectedHoldsTheBackgroundWorkWithTheConnectedGateways() = withEnv { env ->
        assertEquals(false, env.model.chat.backgroundWork.value.stayConnected)
        env.model.setStayConnected(true)
        assertEquals("no gateway, nothing to stay connected to", false, env.model.chat.backgroundWork.value.isActive)
        env.addAndConnect(name = "Work")
        env.eventually("stay connected summary") { env.model.chat.backgroundWork.value.connectedGatewayNames == listOf("Work") }
        val summary = env.model.chat.backgroundWork.value
        assertTrue(summary.stayConnected && summary.keepsService && summary.isActive && !summary.hasWork)
        assertEquals(true, env.preferences.notificationPreferences.value.stayConnected)
        env.model.setStayConnected(false)
        assertEquals(false, env.model.chat.backgroundWork.value.isActive)
    }

    // MARK: - Test harness

    private class TestEnv(
        val manager: MultiGatewayManager,
        val fake: FakeNotificationGateway,
        val preferences: InMemoryPreferences,
        val deliverer: RecordingNotificationDeliverer,
        val model: AppModel,
        val dispatcher: CoroutineDispatcher,
    ) {
        suspend fun eventually(what: String, condition: () -> Boolean) {
            repeat(400) {
                if (condition()) return
                delay(5)
            }
            assertTrue("timed out waiting for $what", condition())
        }

        suspend fun addAndConnect(id: String = "g1", name: String = "Work") {
            model.addGateway(
                remoteGateway(id, "wss://gw.example/api/ws").copy(
                    name = name,
                    operatorName = "ops",
                ),
            )
            eventually("$id connected") { model.stateFor(id) == ConnectionState.Connected }
        }

        suspend fun openReady(gatewayId: String = "g1", sessionId: String, title: String?): SessionRef {
            val ref = SessionRef(gatewayId, sessionId)
            model.chat.openSession(gatewayId, sessionId, "default", title).join()
            eventually("$sessionId loaded") { model.chat.sessions.value[ref]?.state?.historyLoaded == true }
            return ref
        }
    }

    private fun withEnv(block: suspend (TestEnv) -> Unit) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                val core = HermesClient(manager)
                val fake = FakeNotificationGateway(core)
                val preferences = InMemoryPreferences()
                val deliverer = RecordingNotificationDeliverer()
                val model = AppModel(
                    manager = manager,
                    client = fake,
                    preferences = preferences,
                    notifications = deliverer,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    hostResolver = { emptyArray() },
                )
                val env = TestEnv(manager, fake, preferences, deliverer, model, dispatcher)
                try {
                    withTimeout(10_000) {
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

    private class FakeNotificationGateway(
        core: HermesClientInterface,
    ) : HermesClientInterface by core {
        override fun setListener(listener: GatewayListener) = Unit
        override fun hasRestAccess(gatewayId: String): Boolean = true
        override suspend fun connect(gatewayId: String) = Unit
        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        @Volatile var sidebarSessions: List<SessionSummary> = emptyList()
        @Volatile var sidebarMessaging: List<SessionSummary> = emptyList()

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(
                ProfileSessions(
                    profile = ProfileSummary("default", null, true, null, null),
                    sessions = sidebarSessions,
                    error = null,
                    messaging = sidebarMessaging,
                ),
            )

        var waiting: List<SessionEvent> = emptyList()

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot = SessionSnapshot(
            sessionId,
            sessionId,
            profile ?: "default",
            false,
            1L,
            1L,
            0u,
            emptyList<TranscriptMessage>(),
            emptyList(),
            emptySessionInfo,
            openPrompts = waiting,
        )

        override suspend fun respondApproval(
            gatewayId: String,
            sessionId: String,
            promptId: String,
            choice: String,
            executionGeneration: Long?,
        ): String = choice

        override suspend fun respondClarify(
            gatewayId: String,
            sessionId: String,
            requestId: String,
            answers: Map<String, String>?,
        ) = Unit

        override suspend fun respondSudo(gatewayId: String, requestId: String, password: String) = Unit

        override suspend fun respondSecret(gatewayId: String, requestId: String, value: String) = Unit

        override suspend fun interrupt(gatewayId: String, sessionId: String, profile: String?) = Unit
    }
}
