package tech.route.angelos.android.platform

import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.model.BackgroundWorkSummary
import tech.route.angelos.android.model.SessionRef
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * When the app asks for [ActiveWorkService], and what it does with a "no". Android's own rules for
 * which starts it allows are not modelled: the platform answers are the fakes here.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ActiveWorkStarterTest {
    private val app: HermesApplication
        get() = ApplicationProvider.getApplicationContext()

    private val s1 = SessionRef("g1", "s1")
    private val running = BackgroundWorkSummary(runningRefs = listOf(s1), gatewayNames = listOf("Work"), primaryRef = s1)
    private val staying = BackgroundWorkSummary(stayConnected = true, connectedGatewayNames = listOf("Work"))

    private class Harness(context: android.content.Context) {
        val started = mutableListOf<Intent>()
        val refusedFor = mutableListOf<BackgroundWorkSummary>()
        var refuse = false
        var serviceRunning = false
        val starter = ActiveWorkStarter(
            startForegroundService = {
                if (refuse) throw IllegalStateException("not allowed")
                started += it
            },
            serviceIntent = { Intent(context, ActiveWorkService::class.java) },
            isServiceRunning = { serviceRunning },
            onRefused = { refusedFor += it },
        )
    }

    @Test
    fun workThatStartsWhileTheAppIsOnScreenStartsTheForegroundServiceOnceThenLeavesItToTheService() {
        val h = Harness(app)
        h.starter.sync(BackgroundWorkSummary(), appActive = true)
        assertTrue("nothing to carry yet", h.started.isEmpty())

        h.starter.sync(running, appActive = true)
        val intent = h.started.single()
        assertEquals(ActiveWorkService.ACTION_SYNC_WORK, intent.action)
        assertTrue("a foreground start promises the promotion", intent.getBooleanExtra(ActiveWorkService.EXTRA_PROMOTE_NOW, false))
        assertTrue("for work, not for staying connected", intent.getBooleanExtra(ActiveWorkService.EXTRA_PLACEHOLDER_WORK, false))

        // The user leaves, more state comes: the service is there, it observes the model itself.
        h.starter.sync(running, appActive = false)
        h.starter.sync(running.copy(waitingRefs = listOf(s1)), appActive = false)
        assertEquals("no start from the background, which Android forbids", 1, h.started.size)
        assertTrue(h.refusedFor.isEmpty())
    }

    @Test
    fun stayingConnectedAtLaunchStartsItWhileTheAppIsOnScreenAsAConnectionNotAsWork() {
        val h = Harness(app)
        h.starter.sync(staying, appActive = true)
        val intent = h.started.single()
        assertFalse(intent.getBooleanExtra(ActiveWorkService.EXTRA_PLACEHOLDER_WORK, true))
        // A turn on top of it needs no second start.
        h.starter.sync(staying.copy(runningRefs = listOf(s1)), appActive = true)
        assertEquals(1, h.started.size)
    }

    @Test
    fun aServiceTheSystemOrABootStartedIsLeftAloneAndNeverReportedRefused() {
        val h = Harness(app)
        h.serviceRunning = true
        // A process only a service started: the app never says it is on screen, and Android would refuse a start.
        h.refuse = true
        h.starter.sync(staying, appActive = false)
        assertTrue(h.started.isEmpty())
        assertTrue("no false alarm after every restart", h.refusedFor.isEmpty())
    }

    @Test
    fun aRefusedStartIsReportedOnceNotRetriedAndNothingIsHeldForIt() {
        val h = Harness(app)
        h.refuse = true
        // Work that begins where Android allows no start: tried once, said once.
        h.starter.sync(running, appActive = false)
        assertEquals(listOf(running), h.refusedFor)
        h.starter.sync(running.copy(gatewayNames = listOf("Work", "Home")), appActive = false)
        h.starter.sync(running, appActive = false)
        assertEquals("no retry loop", 1, h.refusedFor.size)

        // The app on screen: Android allows a start again, and it works.
        h.refuse = false
        h.starter.sync(running, appActive = true)
        assertEquals(1, h.started.size)
        assertEquals(1, h.refusedFor.size)
    }

    @Test
    fun aRefusalOnScreenWaitsForTheNextTimeTheAppComesOnScreen() {
        val h = Harness(app)
        h.refuse = true
        h.starter.sync(running, appActive = true)
        h.starter.sync(running.copy(gatewayNames = listOf("Work", "Home")), appActive = true)
        assertEquals(1, h.refusedFor.size)
        h.starter.sync(running, appActive = false)
        h.refuse = false
        h.starter.sync(running, appActive = true)
        assertEquals("on screen again", 1, h.started.size)
    }

    @Test
    fun anEpisodeThatEndsStartsAFreshOneAndAServiceThatStoppedItselfIsNotStartedBehindTheUsersBack() {
        val h = Harness(app)
        h.starter.sync(running, appActive = true)
        assertEquals(1, h.started.size)

        // The service stopped (the user's Stop, a time limit) while the same work still reads as running.
        h.starter.sync(running.copy(gatewayNames = listOf("Work", "Home")), appActive = true)
        h.starter.sync(running, appActive = false)
        assertEquals("not started again for what was stopped", 1, h.started.size)

        // The work ends; the next one is a new episode.
        h.starter.sync(BackgroundWorkSummary(), appActive = true)
        h.starter.sync(running, appActive = true)
        assertEquals(2, h.started.size)
    }
}
