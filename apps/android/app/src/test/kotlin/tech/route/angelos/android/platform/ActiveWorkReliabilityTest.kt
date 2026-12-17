package tech.route.angelos.android.platform

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.app.Service
import android.content.ComponentName
import android.content.ContextWrapper
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Looper
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.BackgroundWorkSummary
import tech.route.angelos.android.model.NotificationPreferences
import tech.route.angelos.android.model.SessionRef
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * What keeps Hermes's work and "Stay connected for notifications" going in the background, and
 * what the user hears when Android says no. The platform's own answers (which starts it allows, how
 * it restarts a service) are not modelled here: these tests pin what the app does with each answer.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ActiveWorkReliabilityTest {
    private val app: HermesApplication
        get() = ApplicationProvider.getApplicationContext()

    private val s1 = SessionRef("g1", "s1")
    private val s2 = SessionRef("g1", "s2")

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    private fun optIn(on: Boolean) =
        AndroidPreferences(app).setNotificationPreferences(NotificationPreferences(stayConnected = on))

    private fun turn(vararg refs: SessionRef) = BackgroundWorkSummary(
        runningRefs = refs.toList(), gatewayNames = listOf("Work"), primaryRef = refs.firstOrNull(),
    )

    // MARK: - Promotion while the app is on screen

    @Test
    fun inFlightWorkIsPromotedWhileTheAppIsOnScreenAndItsLimitsCountOnlyOnceItIsCarriedAway() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val types = mutableListOf<Int>()
        val acquisitions = mutableListOf<Long>()
        val notices = mutableListOf<String>()
        lateinit var coordinator: ActiveWorkCoordinator
        coordinator = ActiveWorkCoordinator(
            scope = scope,
            turnGraceMs = 40L,
            turnHoldLimitMs = 120L,
            onStartOrUpdateForeground = { types += ActiveWorkService.foregroundTypes(coordinator.holdsWork, it.keepsService) },
            onStopForegroundService = {},
            onAcquireWakeLock = { acquisitions += it },
            onReleaseWakeLock = {},
            onInterruptRunning = {},
            onPostNotice = { notices += it },
        )
        try {
            // Android allows the promotion now; it may not once the app has left.
            coordinator.onStateChanged(turn(s1), appActive = true)
            assertTrue(coordinator.isForegroundActive)
            assertTrue(coordinator.holdsWork)
            assertEquals(ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC, types.last())
            // Nothing is awake or timed on screen: the hold limits are for the background.
            assertFalse(coordinator.isWakeLockHeld)
            assertTrue(coordinator.activeTurnHolds.isEmpty())
            delay(200L)
            assertTrue("no limit runs while the app is on screen", coordinator.isForegroundActive)
            assertTrue(notices.isEmpty())

            // Carried into the background: the wake lock and the limit start there.
            coordinator.onStateChanged(turn(s1), appActive = false)
            assertTrue(coordinator.isWakeLockHeld)
            assertEquals(setOf(s1), coordinator.activeTurnHolds)
            assertEquals(ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC, types.last())
            delay(250L)
            assertEquals(listOf(ActiveWorkCoordinator.STILL_WAITING_NOTICE), notices)
            assertFalse(coordinator.isForegroundActive)
        } finally {
            coordinator.close()
            scope.cancel()
        }
    }

    @Test
    fun aStopIsNotUndoneByTheSameWorkReadingAsRunningAgainButNewWorkIsHeld() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        var interrupts = 0
        val notices = mutableListOf<String>()
        val updates = mutableListOf<BackgroundWorkSummary>()
        val coordinator = ActiveWorkCoordinator(
            scope = scope,
            turnGraceMs = 40L,
            onStartOrUpdateForeground = { updates += it },
            onStopForegroundService = {},
            onAcquireWakeLock = {},
            onReleaseWakeLock = {},
            onInterruptRunning = { interrupts += 1 },
            onPostNotice = { notices += it },
        )
        try {
            coordinator.onStateChanged(turn(s1), appActive = true)
            assertTrue(coordinator.isForegroundActive)
            coordinator.stopFromUser()
            assertFalse(coordinator.isForegroundActive)
            assertEquals(1, interrupts)
            assertEquals(listOf(ActiveWorkCoordinator.STOPPED_NOTICE), notices)

            // The interrupted chat still reads as running for a moment, and the summary changes around it.
            coordinator.onStateChanged(turn(s1).copy(gatewayNames = listOf("Work", "Home")), appActive = true)
            assertFalse("what the user stopped is not held again", coordinator.isForegroundActive)
            assertFalse(coordinator.holdsWork)

            // Another chat's work is new work; the notification counts only what is held.
            coordinator.onStateChanged(turn(s1, s2), appActive = true)
            assertTrue(coordinator.isForegroundActive)
            assertEquals(listOf(s2), updates.last().runningRefs)

            // The stopped chat finishes and later runs again: that is new work too.
            coordinator.onStateChanged(BackgroundWorkSummary(), appActive = true)
            coordinator.onStateChanged(turn(s1), appActive = true)
            assertEquals(listOf(s1), updates.last().runningRefs)
        } finally {
            coordinator.close()
            scope.cancel()
        }
    }

    // MARK: - After the system reclaimed the process

    @Test
    fun aNullIntentRestartWithTheOptInPromotesAgainAndKeepsTheServiceRestartable() {
        optIn(true)
        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        val service = controller.get()
        val result = service.onStartCommand(null, Service.START_FLAG_REDELIVERY, 1)
        assertEquals("restartable again after another reclaim", Service.START_STICKY, result)
        val notification = shadowOf(service).lastForegroundNotification
        assertNotNull("the restarted service is back in the foreground at once", notification)
        assertEquals(
            BackgroundWorkSummary.STAY_CONNECTING_TEXT,
            notification!!.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString(),
        )
        assertEquals(ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE, service.foregroundServiceType)
        controller.destroy()
    }

    @Test
    fun aNullIntentRestartAfterTheOptInWasSwitchedOffRestoresNothing() {
        optIn(false)
        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        val service = controller.get()
        val result = service.onStartCommand(null, Service.START_FLAG_REDELIVERY, 1)
        assertEquals(Service.START_NOT_STICKY, result)
        assertNull("no foreground notification for something the user turned off", shadowOf(service).lastForegroundNotification)
        assertTrue(shadowOf(service).isStoppedBySelf)
        controller.destroy()
    }

    @Test
    fun onlyTheOptInMakesTheServiceRestartableNotWorkInFlightOrTheRelay() {
        optIn(false)
        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        val service = controller.get()
        val sync = Intent(app, ActiveWorkService::class.java).setAction(ActiveWorkService.ACTION_SYNC_WORK)
            .putExtra(ActiveWorkService.EXTRA_PROMOTE_NOW, true)
        assertEquals("work is not resumed after a reclaim", Service.START_NOT_STICKY, service.onStartCommand(sync, 0, 1))
        controller.destroy()

        optIn(true)
        val staying = Robolectric.buildService(ActiveWorkService::class.java).create()
        // Stop ends the turns, not the connection: it stays restartable while the opt-in is on.
        assertEquals(
            Service.START_STICKY,
            staying.get().onStartCommand(Intent(app, ActiveWorkService::class.java).setAction(ActiveWorkService.ACTION_STOP_WORK), 0, 2),
        )
        // Turned off from the notification: not restartable any more.
        optIn(false)
        assertEquals(
            Service.START_NOT_STICKY,
            staying.get().onStartCommand(Intent(app, ActiveWorkService::class.java).setAction(ActiveWorkService.ACTION_SYNC_WORK), 0, 3),
        )
        staying.destroy()
    }

    @Test
    fun aStartWhoseWorkEndedBeforeTheServiceWasUpKeepsItsPromiseThenEnds() {
        val model: AppModel = runBlocking { app.appModel.await() }.also { idle() }
        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        val service = controller.get()
        val promoted = mutableListOf<Int>()
        service.foregroundStarter = { _, _, types -> promoted += types }
        // The model is attached (nothing runs now), then the start the app made for work arrives.
        service.attachModel(model, observeScope = CoroutineScope(SupervisorJob()).also { it.cancel() })
        val start = Intent(app, ActiveWorkService::class.java).setAction(ActiveWorkService.ACTION_SYNC_WORK)
            .putExtra(ActiveWorkService.EXTRA_PROMOTE_NOW, true)
            .putExtra(ActiveWorkService.EXTRA_PLACEHOLDER_WORK, true)
        service.onStartCommand(start, 0, 1)
        assertEquals(
            "startForegroundService() is answered with a foreground promotion, as dataSync",
            listOf(ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC), promoted,
        )
        assertTrue("and nothing holds the service now, so it ends", shadowOf(service).isStoppedBySelf)
        assertFalse(service.coordinator.isForegroundActive)
        controller.destroy()
    }

    // MARK: - After a reboot

    @Test
    fun bootStartsTheServiceOnlyWithTheOptInAndAsAForegroundStart() {
        optIn(false)
        BootReceiver().onReceive(app, Intent(Intent.ACTION_BOOT_COMPLETED))
        assertNull(shadowOf(app).nextStartedService)

        optIn(true)
        BootReceiver().onReceive(app, Intent(Intent.ACTION_BOOT_COMPLETED))
        val started = shadowOf(app).nextStartedService
        assertNotNull(started)
        assertEquals(ActiveWorkService::class.java.name, started!!.component?.className)
        assertTrue(started.getBooleanExtra(ActiveWorkService.EXTRA_PROMOTE_NOW, false))
    }

    @Test
    fun bootAndReclaimSkipForegroundServiceWhenAllSavedGatewaysArePaused() {
        val gatewaysFile = java.io.File(app.noBackupFilesDir, "gateways.json")
        gatewaysFile.writeText(
            """{"gateways":[{"id":"g1","name":"Alpha","paused":true},{"id":"g2","name":"Beta","paused":true}]}""",
        )
        try {
            optIn(true)
            shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
            BootReceiver().onReceive(app, Intent(Intent.ACTION_BOOT_COMPLETED))
            assertNull("boot must not start foreground service when all gateways are paused", shadowOf(app).nextStartedService)

            BootReceiver().onReceive(refusing(), Intent(Intent.ACTION_BOOT_COMPLETED))
            assertTrue("boot must not post refusal notification when all gateways are paused", postedRefusals().isEmpty())

            val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
            val service = controller.get()
            val result = service.onStartCommand(null, Service.START_FLAG_REDELIVERY, 1)
            assertEquals("reclaim must return START_NOT_STICKY when all gateways are paused", Service.START_NOT_STICKY, result)
            assertNull("reclaim must not promote foreground when all gateways are paused", shadowOf(service).lastForegroundNotification)
            assertTrue(shadowOf(service).isStoppedBySelf)
            controller.destroy()
        } finally {
            gatewaysFile.delete()
        }
    }

    @Test
    fun aBootStartAndroidRefusesIsSaidInTheUsersLanguageWhenNotificationsAllowIt() {
        optIn(true)
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        BootReceiver().onReceive(refusing(), Intent(Intent.ACTION_BOOT_COMPLETED))
        val posted = postedRefusals()
        assertEquals(1, posted.size)
        assertEquals(app.getString(tech.route.angelos.android.R.string.background_refused_stay_connected), text(posted.single()))
        assertNotNull("tapping it opens the app", posted.single().contentIntent)
    }

    @Test
    fun aRefusedBootStartWithNotificationsDeniedStaysQuietAndDoesNotFail() {
        optIn(true)
        BootReceiver().onReceive(refusing(), Intent(Intent.ACTION_BOOT_COMPLETED))
        assertTrue(postedRefusals().isEmpty())
    }

    // MARK: - A start the app makes itself

    @Test
    fun aStartAndroidRefusesIsReportedOnceAndNotTriedAgainUntilTheAppIsOnScreenAgain() {
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val model: AppModel = runBlocking { app.appModel.await() }.also { idle() }
        val calls = mutableListOf<Intent>()
        val context = refusing { calls += it }
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        try {
            ActiveWorkService.observeModelInProcess(context, model, scope)
            idle()
            model.chat.groups.setBotRelayEnabled(true)
            idle()
            assertEquals("one attempt", 1, calls.size)
            assertEquals(ActiveWorkCoordinator.REFUSED_NOTICE, model.chat.lastNotice.value)
            assertEquals(1, postedRefusals().size)

            // Leaving: no new attempt from where Android just said no (the old code asked again at once).
            model.setAppActive(false)
            idle()
            assertEquals("no retry loop", 1, calls.size)
            assertEquals(1, postedRefusals().size)

            // On screen again, a start is allowed: tried once more.
            model.setAppActive(true)
            idle()
            assertEquals(2, calls.size)
        } finally {
            scope.cancel()
            model.chat.groups.setBotRelayEnabled(false)
        }
    }

    @Test
    fun aServiceThatExistsInTheProcessIsNeverAskedForAgainByTheApp() {
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val model: AppModel = runBlocking { app.appModel.await() }.also { idle() }
        val calls = mutableListOf<Intent>()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        // The service a reboot or a restart started: the process is in the background, a start would be refused.
        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        try {
            assertTrue(app.activeWorkServiceRunning)
            ActiveWorkService.observeModelInProcess(refusing { calls += it }, model, scope)
            model.setAppActive(false)
            model.chat.groups.setBotRelayEnabled(true)
            idle()
            assertTrue("no ask", calls.isEmpty())
            assertTrue("and no false alarm", postedRefusals().isEmpty())
            assertNull(model.chat.lastNotice.value)
        } finally {
            scope.cancel()
            model.chat.groups.setBotRelayEnabled(false)
            controller.destroy()
        }
        assertFalse("gone with the service", app.activeWorkServiceRunning)
    }

    // MARK: - When Android refuses the foreground

    @Test
    fun aRefusalReleasesWhatWasHeldSaysSoOnceAndIsNotAttemptedAgainUntilTheAppIsOnScreen() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val updates = mutableListOf<BackgroundWorkSummary>()
        val notices = mutableListOf<String>()
        val refusals = mutableListOf<BackgroundWorkSummary>()
        var stops = 0
        val coordinator = ActiveWorkCoordinator(
            scope = scope,
            onStartOrUpdateForeground = { updates += it },
            onStopForegroundService = { stops += 1 },
            onAcquireWakeLock = {},
            onReleaseWakeLock = {},
            onInterruptRunning = {},
            onPostNotice = { notices += it },
            onPostRefusedSystemNotification = { refusals += it },
        )
        try {
            coordinator.onStateChanged(turn(s1), appActive = false)
            assertTrue(coordinator.isForegroundActive)
            assertTrue(coordinator.isWakeLockHeld)

            coordinator.onForegroundRefused()
            assertFalse("not active: Android refused it", coordinator.isForegroundActive)
            assertFalse(coordinator.isWakeLockHeld)
            assertFalse(coordinator.holdsWork)
            assertTrue(coordinator.activeTurnHolds.isEmpty())
            assertEquals(1, stops)
            assertEquals(listOf(ActiveWorkCoordinator.REFUSED_NOTICE), notices)
            assertEquals(1, refusals.size)

            // More state, the same work: nothing is attempted, nothing is said again.
            val before = updates.size
            coordinator.onStateChanged(turn(s1).copy(gatewayNames = listOf("Work", "Home")), appActive = false)
            assertEquals(before, updates.size)
            assertFalse(coordinator.isForegroundActive)
            assertEquals(1, notices.size)

            // On screen again, a promotion is allowed: attempted once more.
            coordinator.onStateChanged(turn(s1), appActive = true)
            assertTrue(coordinator.isForegroundActive)
        } finally {
            coordinator.close()
            scope.cancel()
        }
    }

    @Test
    fun aRefusedPromotionAfterARestartEndsTheServiceTellsTheUserAndDoesNotTryAgain() {
        optIn(true)
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        val service = controller.get()
        var attempts = 0
        service.foregroundStarter = { _, _, _ ->
            attempts += 1
            throw IllegalStateException("startForeground() not allowed")
        }
        service.onStartCommand(null, Service.START_FLAG_REDELIVERY, 1)
        assertEquals("one attempt, not a loop", 1, attempts)
        assertFalse("no active state Android did not grant", service.coordinator.isForegroundActive)
        assertTrue(shadowOf(service).isStoppedBySelf)
        assertEquals(
            app.getString(tech.route.angelos.android.R.string.background_refused_stay_connected),
            text(postedRefusals().single()),
        )
        controller.destroy()
    }

    @Test
    fun aRefusedWorkTypeFallsBackToStayingConnectedAndKeepsTheServiceForIt() {
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        val service = controller.get()
        val tried = mutableListOf<Int>()
        service.foregroundStarter = { _, _, types ->
            tried += types
            // Android 15's dataSync limit, used up: only that type is refused.
            if (types and ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC != 0) throw IllegalStateException("dataSync time limit")
        }
        val staying = BackgroundWorkSummary(stayConnected = true, connectedGatewayNames = listOf("Work"))
        service.coordinator.onStateChanged(staying.copy(runningRefs = listOf(s1), primaryRef = s1), appActive = false)
        assertEquals(
            listOf(
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC or ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
            ),
            tried,
        )
        assertTrue("staying connected goes on", service.coordinator.isForegroundActive)
        assertFalse(service.coordinator.holdsWork)
        assertFalse(shadowOf(service).isStoppedBySelf)
        assertEquals(app.getString(tech.route.angelos.android.R.string.background_refused_work), text(postedRefusals().single()))

        // The same work is not tried again; only the connection is kept up.
        service.coordinator.onStateChanged(
            staying.copy(runningRefs = listOf(s1), primaryRef = s1, gatewayNames = listOf("Work")), appActive = false,
        )
        assertEquals(listOf(ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE), tried.drop(2).distinct())
        assertEquals(1, tried.count { it and ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC != 0 })
        controller.destroy()
    }

    @Test
    fun aRefusedWorkPromotionNothingElseHoldsEndsTheServiceAndPostsTheNoticeInTheApp() {
        val model: AppModel = runBlocking { app.appModel.await() }.also { idle() }
        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        val service = controller.get()
        service.attachModel(model, observeScope = CoroutineScope(SupervisorJob()).also { it.cancel() })
        service.foregroundStarter = { _, _, _ -> throw SecurityException("missing foreground service type permission") }
        service.coordinator.onStateChanged(turn(s1), appActive = false)
        assertFalse(service.coordinator.isForegroundActive)
        assertFalse(service.isWakeLockHeld)
        assertTrue(shadowOf(service).isStoppedBySelf)
        assertEquals(ActiveWorkCoordinator.REFUSED_NOTICE, model.chat.lastNotice.value)
        controller.destroy()
    }

    @Test
    fun aPromotionThatWorksTakesAnEarlierRefusalNotificationDown() {
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        ActiveWorkService.postBackgroundRefusedNotification(app, BackgroundWorkSummary(stayConnected = true))
        assertEquals(1, postedRefusals().size)
        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        controller.get().coordinator.onStateChanged(
            BackgroundWorkSummary(stayConnected = true, connectedGatewayNames = listOf("Work")), appActive = true,
        )
        assertTrue(controller.get().coordinator.isForegroundActive)
        assertTrue(postedRefusals().isEmpty())
        controller.destroy()
    }

    @Test
    @Config(sdk = [35], qualifiers = "ar")
    fun theRefusalNotificationSpeaksTheAppsLanguage() {
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        ActiveWorkService.postBackgroundRefusedNotification(app, BackgroundWorkSummary(stayConnected = true))
        ActiveWorkService.postBackgroundRefusedNotification(app, turn(s1))
        val posted = shadowOf(app.getSystemService(NotificationManager::class.java)).allNotifications.single()
        val text = text(posted)!!
        assertEquals("one replaces the last", app.getString(tech.route.angelos.android.R.string.background_refused_work), text)
        assertTrue("Arabic, not the English default", text.any { it in '؀'..'ۿ' })
        assertTrue(posted.extras.getCharSequence(Notification.EXTRA_TITLE)!!.any { it in '؀'..'ۿ' })
        // Nothing of any chat is in it: only what Android refused and where to go.
        assertFalse(text.contains("Work") || text.contains("s1"))
    }

    // MARK: - The platform's time limit (Android 15 onTimeout)

    @Test
    fun theDataSyncTimeoutLeavesStayingConnectedHeldAndNotRestartedAsWork() {
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        val service = controller.get()
        val staying = BackgroundWorkSummary(stayConnected = true, connectedGatewayNames = listOf("Work"))
        service.coordinator.onStateChanged(staying.copy(runningRefs = listOf(s1), primaryRef = s1), appActive = false)
        assertEquals(
            ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC or ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
            service.foregroundServiceType,
        )
        service.onTimeout(1, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        assertTrue(service.coordinator.isForegroundActive)
        assertFalse(service.coordinator.holdsWork)
        assertFalse(service.isWakeLockHeld)
        assertFalse(shadowOf(service).isStoppedBySelf)
        assertEquals(ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE, service.foregroundServiceType)
        assertEquals(
            ActiveWorkCoordinator.STILL_WAITING_NOTICE,
            shadowOf(app.getSystemService(NotificationManager::class.java))
                .getNotification(AndroidNotificationDeliverer.NOTIFICATION_ID_STILL_WAITING)
                .extras.getCharSequence(Notification.EXTRA_TEXT)?.toString(),
        )
        controller.destroy()
    }

    // MARK: - Harness

    private fun refusing(onCall: (Intent) -> Unit = {}) = object : ContextWrapper(app) {
        override fun getApplicationContext() = app
        override fun startForegroundService(service: Intent): ComponentName? {
            onCall(service)
            throw IllegalStateException("startForegroundService() not allowed due to mAllowStartForeground false")
        }
    }

    private fun postedRefusals(): List<Notification> {
        val manager = app.getSystemService(NotificationManager::class.java)
        return shadowOf(manager).allNotifications.filter { it.extras.getCharSequence(Notification.EXTRA_TITLE)?.toString() == app.getString(tech.route.angelos.android.R.string.background_refused_title) }
    }

    private fun text(notification: Notification) = notification.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString()
}
