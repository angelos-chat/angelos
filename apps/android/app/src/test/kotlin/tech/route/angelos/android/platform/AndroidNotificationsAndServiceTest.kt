package tech.route.angelos.android.platform

import android.Manifest
import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import android.content.Intent
import androidx.core.app.NotificationCompat
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.core.KanbanNeedKind
import tech.route.angelos.android.model.AppNotificationFormatter
import tech.route.angelos.android.model.BackgroundWorkSummary
import tech.route.angelos.android.model.KanbanNotificationPayload
import tech.route.angelos.android.model.KanbanTaskTarget
import tech.route.angelos.android.model.NotificationAuthorizationStatus
import tech.route.angelos.android.model.PromptKind
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.UserNotificationPayload
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class AndroidNotificationsAndServiceTest {
    private val context: Application
        get() = ApplicationProvider.getApplicationContext()

    @Test
    fun channelsAreCreatedWithHighImportanceForPromptsAndLowForActiveWork() {
        val deliverer = AndroidNotificationDeliverer(context)
        assertNotNull(deliverer)
        val nm = context.getSystemService(NotificationManager::class.java)
        val approvals = nm.getNotificationChannel(AndroidNotificationDeliverer.CHANNEL_APPROVALS)
        val questions = nm.getNotificationChannel(AndroidNotificationDeliverer.CHANNEL_QUESTIONS)
        val secrets = nm.getNotificationChannel(AndroidNotificationDeliverer.CHANNEL_SECRETS)
        val activeWork = nm.getNotificationChannel(AndroidNotificationDeliverer.CHANNEL_ACTIVE_WORK)

        assertNotNull(approvals)
        assertNotNull(questions)
        assertNotNull(secrets)
        assertNotNull(activeWork)
        assertEquals(NotificationManager.IMPORTANCE_HIGH, approvals.importance)
        assertEquals(NotificationManager.IMPORTANCE_HIGH, questions.importance)
        assertEquals(NotificationManager.IMPORTANCE_HIGH, secrets.importance)
        assertEquals(NotificationManager.IMPORTANCE_LOW, activeWork.importance)
        assertEquals(Notification.VISIBILITY_PRIVATE, approvals.lockscreenVisibility)
        assertTrue(approvals.canShowBadge())
        assertFalse(activeWork.canShowBadge())
    }

    @Test
    fun aRefusalInTheOnboardingIsNotAskedAgainAtTheFirstNotification() = runBlocking {
        val deliverer = AndroidNotificationDeliverer(context)
        deliverer.onPermissionAskedElsewhere(granted = false)
        assertEquals(NotificationAuthorizationStatus.Denied, deliverer.authorizationStatus())

        val ref = SessionRef("g1", "s1")
        deliverer.deliver(
            UserNotificationPayload(
                identifier = AppNotificationFormatter.notificationIdentifier(ref, "a1"),
                threadIdentifier = AppNotificationFormatter.sessionThreadIdentifier(ref),
                ref = ref,
                requestId = "a1",
                kind = PromptKind.Approval,
                title = "Approval Required",
                subtitle = null,
                body = "rm -rf build",
                sound = true,
            ),
        )
        assertFalse("the same permission is not asked twice in a row", deliverer.shouldPromptPermission.value)
    }

    @Test
    fun waitingRequestNotificationUsesMessagingStylePrivateLockscreenBadgeAndWithdraws() = runBlocking {
        val shadowApp = shadowOf(context)
        val deliverer = AndroidNotificationDeliverer(context)

        // Without POST_NOTIFICATIONS granted yet, first delivery requests permission lazily instead of posting.
        assertEquals(NotificationAuthorizationStatus.NotDetermined, deliverer.authorizationStatus())
        assertFalse(deliverer.shouldPromptPermission.value)

        val ref = SessionRef("g1", "s1")
        val id = AppNotificationFormatter.notificationIdentifier(ref, "a1")
        val threadId = AppNotificationFormatter.sessionThreadIdentifier(ref)
        val payload = UserNotificationPayload(
            identifier = id,
            threadIdentifier = threadId,
            ref = ref,
            requestId = "a1",
            kind = PromptKind.Approval,
            title = "Approval Required",
            subtitle = "Deploy · Work",
            body = "Clean build: rm -rf build",
            sound = true,
        )

        deliverer.deliver(payload)
        deliverer.updateDock(pendingCount = 2, requestAttention = true)
        assertTrue(deliverer.shouldPromptPermission.value)

        // Grant permission and notify deliverer -> posts the queued notification with badge count 2.
        shadowApp.grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        deliverer.onPermissionRequestResult(granted = true)
        assertFalse(deliverer.shouldPromptPermission.value)
        assertEquals(NotificationAuthorizationStatus.Authorized, deliverer.authorizationStatus())

        val nm = context.getSystemService(NotificationManager::class.java)
        val shadowNm = shadowOf(nm)
        val posted = shadowNm.getNotification(id, AndroidNotificationDeliverer.NOTIFICATION_ID_PROMPT)
        assertNotNull("Expected prompt notification to be posted", posted)
        requireNotNull(posted)

        assertEquals(AndroidNotificationDeliverer.CHANNEL_APPROVALS, posted.channelId)
        assertEquals(Notification.VISIBILITY_PRIVATE, posted.visibility)
        assertNotNull("Public lock-screen fallback must be set", posted.publicVersion)
        assertEquals(
            AndroidNotificationDeliverer.PUBLIC_LOCKSCREEN_TEXT,
            posted.publicVersion.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString(),
        )
        assertEquals(2, posted.number)
        assertEquals(threadId, posted.shortcutId)

        val style = NotificationCompat.MessagingStyle.extractMessagingStyleFromNotification(posted)
        assertNotNull("Expected MessagingStyle conversation notification", style)
        assertEquals("Deploy · Work", style?.conversationTitle?.toString())
        assertEquals("Clean build: rm -rf build", style?.messages?.single()?.text?.toString())

        // Tapping the notification's intent routes to the specific session.
        var activated: SessionRef? = null
        deliverer.setActivationHandler { activated = it }
        val openIntent = AndroidNotificationDeliverer.openSessionIntent(context, ref, "a1")
        assertTrue(deliverer.handleIntent(openIntent))
        assertEquals(ref, activated)

        // Withdrawing removes the notification from NotificationManager.
        deliverer.withdraw(listOf(id))
        assertEquals(0, shadowNm.allNotifications.size)
    }

    @Test
    fun activeWorkCoordinatorHoldsWakeLockSurvivesTenMinutesStopsAfterGraceAndHandlesTimeout() = runBlocking {
        var virtualNowMs = 1_000L
        val stepGate = ArrayDeque<CompletableDeferred<Long>>()
        // Test-controlled scope where each delay registers its duration so we can step virtual time deterministically.
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val foregroundUpdates = mutableListOf<BackgroundWorkSummary>()
        var stopCount = 0
        val wakeLockAcquisitions = mutableListOf<Long>()
        var wakeLockReleases = 0
        var interruptCount = 0
        val notices = mutableListOf<String>()
        val timeoutNotifications = mutableListOf<String>()

        val coordinator = ActiveWorkCoordinator(
            scope = scope,
            clock = { virtualNowMs },
            turnGraceMs = 40L,
            waitingHoldLimitMs = 120L,
            turnHoldLimitMs = 200L,
            onStartOrUpdateForeground = { foregroundUpdates += it },
            onStopForegroundService = { stopCount += 1 },
            onAcquireWakeLock = { wakeLockAcquisitions += it },
            onReleaseWakeLock = { wakeLockReleases += 1 },
            onInterruptRunning = { interruptCount += 1 },
            onPostNotice = { notices += it },
            onPostTimeoutSystemNotification = { timeoutNotifications += it },
        )

        try {
            val s1 = SessionRef("g1", "s1")
            // 1. Turn starts while app is backgrounded -> acquires hold, starts foreground service & wake lock.
            val runningSummary = BackgroundWorkSummary(
                runningRefs = listOf(s1),
                waitingRefs = emptyList(),
                gatewayNames = listOf("Work"),
                primaryRef = s1,
            )
            coordinator.onStateChanged(runningSummary, appActive = false)
            assertTrue(coordinator.isForegroundActive)
            assertTrue(coordinator.isWakeLockHeld)
            assertEquals(setOf(s1), coordinator.activeTurnHolds)
            assertEquals(1, foregroundUpdates.size)
            assertEquals("1 session running (Work)", foregroundUpdates.last().notificationText)
            assertEquals(1, wakeLockAcquisitions.size)

            // 2. Advance clock by 10 simulated minutes while turn is still running -> hold remains active.
            virtualNowMs += 10L * 60L * 1_000L
            assertTrue(coordinator.isForegroundActive)
            assertTrue(coordinator.isWakeLockHeld)
            assertEquals(0, stopCount)

            // 3. Turn completes -> wake lock released immediately, service stops after short grace period.
            coordinator.onStateChanged(BackgroundWorkSummary(), appActive = false)
            assertFalse(coordinator.isWakeLockHeld)
            assertEquals(1, wakeLockReleases)
            assertTrue("Service stays alive during post-turn grace", coordinator.isForegroundActive)

            kotlinx.coroutines.delay(80L)
            assertFalse("Service stops itself after grace period", coordinator.isForegroundActive)
            assertEquals(1, stopCount)

            // 4. Waiting request hold exceeds its limit (test-clock-driven) -> posts still-waiting notice & stops.
            val waitingSummary = BackgroundWorkSummary(
                runningRefs = emptyList(),
                waitingRefs = listOf(s1),
                gatewayNames = listOf("Work"),
                primaryRef = s1,
            )
            coordinator.onStateChanged(waitingSummary, appActive = false)
            assertTrue(coordinator.isForegroundActive)
            assertEquals(setOf(s1), coordinator.activeWaitingHolds)

            virtualNowMs += 30L * 60L * 1_000L
            kotlinx.coroutines.delay(180L)
            assertFalse(coordinator.isForegroundActive)
            assertEquals(ActiveWorkCoordinator.STILL_WAITING_NOTICE, notices.lastOrNull())
            assertEquals(ActiveWorkCoordinator.STILL_WAITING_NOTICE, timeoutNotifications.lastOrNull())

            // 5. Explicit Stop action interrupts running sessions, posts stopped notice, and stops service.
            coordinator.onStateChanged(runningSummary, appActive = false)
            assertTrue(coordinator.isForegroundActive)
            coordinator.stopFromUser()
            assertFalse(coordinator.isForegroundActive)
            assertFalse(coordinator.isWakeLockHeld)
            assertEquals(1, interruptCount)
            assertEquals(ActiveWorkCoordinator.STOPPED_NOTICE, notices.lastOrNull())
        } finally {
            coordinator.close()
            scope.cancel()
        }
    }

    @Test
    fun activeWorkServiceBuildsPersistentNotificationWithOpenAndStopActionsAndHandlesOnTimeout() {
        val shadowApp = shadowOf(context)
        shadowApp.grantPermissions(Manifest.permission.POST_NOTIFICATIONS)

        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        val service = controller.get()
        val s1 = SessionRef("g1", "s1")
        val summary = BackgroundWorkSummary(
            runningRefs = listOf(s1),
            waitingRefs = listOf(s1),
            gatewayNames = listOf("Work"),
            primaryRef = s1,
        )

        val notification = ActiveWorkService.buildActiveWorkNotification(service, summary)
        assertEquals(AndroidNotificationDeliverer.CHANNEL_ACTIVE_WORK, notification.channelId)
        assertEquals(
            "1 session running · 1 waiting for you (Work)",
            notification.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString(),
        )
        assertEquals(listOf("Open", "Stop"), notification.actions.map { it.title.toString() })

        // Start foreground via coordinator and trigger Android 15 onTimeout.
        service.coordinator.onStateChanged(summary, appActive = false)
        assertTrue(service.coordinator.isForegroundActive)
        assertTrue(service.isWakeLockHeld)

        service.onTimeout(1, android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        assertFalse(service.coordinator.isForegroundActive)
        assertFalse(service.isWakeLockHeld)

        val nm = context.getSystemService(NotificationManager::class.java)
        val timeoutPosted = shadowOf(nm).getNotification(AndroidNotificationDeliverer.NOTIFICATION_ID_STILL_WAITING)
        assertNotNull(timeoutPosted)
        assertEquals(
            ActiveWorkCoordinator.STILL_WAITING_NOTICE,
            timeoutPosted.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString(),
        )

        // Start again and send ACTION_STOP_WORK intent -> stops foreground service.
        service.coordinator.onStateChanged(summary, appActive = false)
        assertTrue(service.coordinator.isForegroundActive)
        service.onStartCommand(
            Intent(service, ActiveWorkService::class.java).setAction(ActiveWorkService.ACTION_STOP_WORK),
            0,
            2,
        )
        assertFalse(service.coordinator.isForegroundActive)
        controller.destroy()
    }

    @Test
    fun kanbanNotificationUsesD8ChannelsPrivateLockscreenStructuredExtrasAndWithdraws() {
        val shadowApp = shadowOf(context)
        shadowApp.grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val deliverer = AndroidNotificationDeliverer(context)
        val nm = context.getSystemService(NotificationManager::class.java)
        val shadowNm = shadowOf(nm)

        val inputTarget = KanbanTaskTarget("g1", "release", "t_1")
        val reviewTarget = KanbanTaskTarget("g1", "docs", "t_1")
        val inputId = "kanban::g1::release::t_1"
        val reviewId = "kanban::g1::docs::t_1"

        deliverer.deliverKanban(
            KanbanNotificationPayload(inputId, inputTarget, KanbanNeedKind.INPUT, "Needs your input", "Release · Work", "Pick region — eu-west?", true),
        )
        deliverer.deliverKanban(
            KanbanNotificationPayload(reviewId, reviewTarget, KanbanNeedKind.REVIEW, "Waiting for your review", "Docs · Work", "Approve copy — Ready", true),
        )

        val inputNote = shadowNm.getNotification(inputId, AndroidNotificationDeliverer.NOTIFICATION_ID_KANBAN)
        val reviewNote = shadowNm.getNotification(reviewId, AndroidNotificationDeliverer.NOTIFICATION_ID_KANBAN)
        assertNotNull(inputNote); assertNotNull(reviewNote)
        requireNotNull(inputNote); requireNotNull(reviewNote)

        assertEquals(AndroidNotificationDeliverer.CHANNEL_QUESTIONS, inputNote.channelId)
        assertEquals(AndroidNotificationDeliverer.CHANNEL_APPROVALS, reviewNote.channelId)
        assertEquals("review notifications carry Open only, never approval actions", listOf("Open"), reviewNote.actions.map { it.title.toString() })
        assertEquals(Notification.VISIBILITY_PRIVATE, inputNote.visibility)
        assertEquals(AndroidNotificationDeliverer.PUBLIC_LOCKSCREEN_TEXT, inputNote.publicVersion.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString())

        // Distinct PendingIntent request codes for same task ID on different boards (D9).
        val pi1 = AndroidNotificationDeliverer.openKanbanTaskPendingIntent(context, inputTarget)
        val pi2 = AndroidNotificationDeliverer.openKanbanTaskPendingIntent(context, reviewTarget)
        assertTrue(shadowOf(pi1).requestCode != shadowOf(pi2).requestCode)

        // Structured intent extras route both cold (buffered) and warm taps.
        val coldIntent = AndroidNotificationDeliverer.openKanbanTaskIntent(context, reviewTarget)
        assertTrue(deliverer.handleIntent(coldIntent))
        var activated: KanbanTaskTarget? = null
        deliverer.setKanbanActivationHandler { activated = it }
        assertEquals(reviewTarget, activated)

        // Withdrawal removes by core identifier.
        deliverer.withdrawKanban(listOf(inputId, reviewId))
        assertEquals(0, shadowNm.allNotifications.size)
    }

    @Test
    fun updateDockDoesNotRepostDismissedKanbanAndPermissionQueueDrainsOnce() {
        val deliverer = AndroidNotificationDeliverer(context)
        val nm = context.getSystemService(NotificationManager::class.java)
        val shadowNm = shadowOf(nm)
        val p1 = KanbanNotificationPayload("kanban::g1::default::t1", KanbanTaskTarget("g1", "default", "t1"), KanbanNeedKind.INPUT, "Needs input", "Default", "Pick region", true)
        val p2 = KanbanNotificationPayload("kanban::g1::default::t2", KanbanTaskTarget("g1", "default", "t2"), KanbanNeedKind.REVIEW, "Review", "Default", "Approve", true)

        deliverer.deliverKanban(p1); deliverer.deliverKanban(p2)
        deliverer.withdrawKanban(listOf(p2.identifier))
        assertEquals(0, shadowNm.allNotifications.size)

        shadowOf(context).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        deliverer.onPermissionRequestResult(granted = true)
        assertNotNull(shadowNm.getNotification(p1.identifier, AndroidNotificationDeliverer.NOTIFICATION_ID_KANBAN))
        assertEquals(1, shadowNm.allNotifications.size)

        nm.cancel(p1.identifier, AndroidNotificationDeliverer.NOTIFICATION_ID_KANBAN)
        deliverer.updateDock(pendingCount = 2, requestAttention = true)
        deliverer.updateDock(pendingCount = 1, requestAttention = false)
        assertEquals("dismissed Kanban alert must stay dismissed", 0, shadowNm.allNotifications.size)
    }
}
