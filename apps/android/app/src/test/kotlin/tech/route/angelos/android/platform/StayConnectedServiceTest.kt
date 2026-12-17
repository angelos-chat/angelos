package tech.route.angelos.android.platform

import android.app.Notification
import android.content.pm.ServiceInfo
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.model.BackgroundWorkSummary
import tech.route.angelos.android.model.ReplyNotification
import tech.route.angelos.android.model.SessionRef
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * "Stay connected for notifications": the service stays in the foreground as `specialUse` with no
 * work and no time limit, holds no wake lock of its own (a gateway's packets wake the device; a
 * short one covers the read they start), and its notification offers Turn off instead of Stop.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class StayConnectedServiceTest {
    private val app: HermesApplication
        get() = ApplicationProvider.getApplicationContext()

    @Test
    fun stayingConnectedHoldsTheServiceWithoutAWakeLockUntilItIsSwitchedOff() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val types = mutableListOf<Int>()
        val acquisitions = mutableListOf<Long>()
        var stops = 0
        lateinit var coordinator: ActiveWorkCoordinator
        coordinator = ActiveWorkCoordinator(
            scope = scope,
            turnGraceMs = 40L,
            activityWakeMs = 15L,
            onStartOrUpdateForeground = { types += ActiveWorkService.foregroundTypes(coordinator.holdsWork, it.keepsService) },
            onStopForegroundService = { stops += 1 },
            onAcquireWakeLock = { acquisitions += it },
            onReleaseWakeLock = {},
            onInterruptRunning = {},
            onPostNotice = {},
        )
        try {
            val idle = BackgroundWorkSummary(stayConnected = true, connectedGatewayNames = listOf("Demo"))
            coordinator.onStateChanged(idle, appActive = true)
            assertTrue("promoted while the app is on screen", coordinator.isForegroundActive)
            assertEquals(ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE, types.last())

            // Off screen with nothing running: still held, and no wake lock.
            coordinator.onStateChanged(idle, appActive = false)
            assertTrue(coordinator.isForegroundActive)
            assertFalse(coordinator.isWakeLockHeld)
            assertTrue(acquisitions.isEmpty())

            // The gateway sends something: a short wake lock only, for the read it starts.
            coordinator.onGatewayActivity()
            assertEquals(listOf(15L), acquisitions)

            // A turn off screen adds dataSync and its own (longer) wake lock; activity leaves that alone.
            val s1 = SessionRef("g1", "s1")
            coordinator.onStateChanged(idle.copy(runningRefs = listOf(s1), primaryRef = s1), appActive = false)
            assertEquals(ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC or ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE, types.last())
            val withTurn = acquisitions.size
            coordinator.onGatewayActivity()
            assertEquals("no short lock over the turn's", withTurn, acquisitions.size)

            // Stop from the notification ends the turn; the service stays for notifications.
            coordinator.stopFromUser()
            assertTrue(coordinator.isForegroundActive)
            assertEquals(0, stops)

            // On screen, gateway activity takes no wake lock at all.
            coordinator.onStateChanged(idle, appActive = true)
            val before = acquisitions.size
            coordinator.onGatewayActivity()
            assertEquals(before, acquisitions.size)

            // Switched off: the service stops.
            coordinator.onStateChanged(BackgroundWorkSummary(), appActive = false)
            assertFalse(coordinator.isForegroundActive)
            assertEquals(1, stops)
        } finally {
            coordinator.close()
            scope.cancel()
        }
    }

    @Test
    fun theOngoingNotificationSaysWhereItIsConnectedAndOffersTurnOff() {
        val idle = BackgroundWorkSummary(stayConnected = true, connectedGatewayNames = listOf("Demo"))
        val notification = ActiveWorkService.buildActiveWorkNotification(app, idle)
        assertEquals(listOf("Open", "Turn off"), notification.actions.map { it.title.toString() })
        assertEquals(
            "Connected to Demo · ${BackgroundWorkSummary.STAY_CONNECTED_TEXT}",
            notification.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString(),
        )
        assertEquals(
            BackgroundWorkSummary.STAY_CONNECTING_TEXT,
            ActiveWorkService.buildActiveWorkNotification(app, idle.copy(connectedGatewayNames = emptyList()))
                .extras.getCharSequence(Notification.EXTRA_TEXT)?.toString(),
        )
        // With a turn running, Stop is back.
        val s1 = SessionRef("g1", "s1")
        val working = ActiveWorkService.buildActiveWorkNotification(app, idle.copy(runningRefs = listOf(s1), primaryRef = s1))
        assertEquals(listOf("Open", "Stop", "Turn off"), working.actions.map { it.title.toString() })
    }

    @Test
    fun aReplyNotificationNamesTheChatAndOpensIt() {
        val ref = SessionRef("g1", "tg-family")
        val built = AndroidNotificationDeliverer.buildReplyNotification(
            app,
            ReplyNotification(ref, "default", "Dinner plans", "Telegram · Family · Demo", "New message", sound = true),
        )
        assertEquals(AndroidNotificationDeliverer.CHANNEL_REPLIES, built.channelId)
        assertEquals("Dinner plans", built.extras.getCharSequence(Notification.EXTRA_TITLE)?.toString())
        assertEquals("New message", built.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString())
        assertEquals("Telegram · Family · Demo", built.extras.getCharSequence(Notification.EXTRA_SUB_TEXT)?.toString())
        assertEquals(Notification.VISIBILITY_PRIVATE, built.visibility)
        assertEquals(AndroidNotificationDeliverer.PUBLIC_REPLY_TEXT, built.publicVersion?.extras?.getCharSequence(Notification.EXTRA_TEXT)?.toString())
        val intent = org.robolectric.Shadows.shadowOf(built.contentIntent).savedIntent
        assertEquals(AndroidNotificationDeliverer.ACTION_OPEN_SESSION, intent.action)
        assertEquals("tg-family", intent.getStringExtra(AndroidNotificationDeliverer.EXTRA_SESSION_ID))
    }

    @Test
    fun theAppDoesNotAskToInstallPackagesForNow() {
        // Left out until it is declared in Play Console (it needs a video). Without it an APK from a
        // chat is offered to Share, not to the installer that would refuse it (SharedFilesTest).
        val info = app.packageManager.getPackageInfo(app.packageName, android.content.pm.PackageManager.GET_PERMISSIONS)
        assertFalse(info.requestedPermissions.orEmpty().contains(android.Manifest.permission.REQUEST_INSTALL_PACKAGES))
    }

}
