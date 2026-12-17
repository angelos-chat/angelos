package tech.route.angelos.android.platform

import android.Manifest
import android.app.Notification
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Color
import android.os.Looper
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.BotScreenActivity
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.core.DisplayLease
import tech.route.angelos.android.core.DisplayLeaseHolder
import tech.route.angelos.android.core.DisplayStatus
import tech.route.angelos.android.core.ScreenUpdate
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.BackgroundWorkSummary
import tech.route.angelos.android.model.BotScreenKey
import tech.route.angelos.android.model.ScreenCanvas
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
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowPowerManager

/**
 * A9 instrumented checks on Robolectric: switching the bot relay on starts `ActiveWorkService` as
 * a `specialUse` foreground service and off stops it; the Screen draws the core's `R G B A`
 * frames into one reused bitmap and follows a resize.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RelayServiceAndScreenTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private val app: HermesApplication
        get() = ApplicationProvider.getApplicationContext()

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    private fun model(): AppModel = runBlocking { app.appModel.await() }.also { idle() }

    // MARK: - The relay switch and its service

    @Test
    fun switchingTheRelayOnStartsTheSpecialUseServiceAndOffStopsIt() {
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val model = model()
        while (shadowOf(app).nextStartedService != null) Unit
        assertFalse(model.chat.groups.state.value.relayEnabled)

        // On, with the app on screen: the service is started at once (a foreground start).
        model.chat.groups.setBotRelayEnabled(true)
        idle()
        val started = shadowOf(app).nextStartedService
        assertNotNull("the relay switch starts the service", started)
        assertEquals(ActiveWorkService::class.java.name, started!!.component?.className)
        assertEquals(ActiveWorkService.ACTION_SYNC_WORK, started.action)

        val controller = Robolectric.buildService(ActiveWorkService::class.java, started).create().startCommand(0, 1)
        idle()
        val service = controller.get()
        assertTrue("in the foreground while the relay is on", service.coordinator.isForegroundActive)
        assertEquals(
            "the relay alone is specialUse (no dataSync cap)",
            ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
            service.foregroundServiceType,
        )
        val notification = shadowOf(service).lastForegroundNotification
        assertNotNull(notification)
        assertEquals(listOf("Open", "Stop", "Turn Relay Off"), notification!!.actions.map { it.title.toString() })
        assertEquals(BackgroundWorkSummary.RELAY_TEXT, notification.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString())
        assertFalse("no wake lock while the app is on screen", service.isWakeLockHeld)

        // Off screen, the relay's 30 s drain needs the CPU: a partial wake lock, released when it is on screen again.
        model.setAppActive(false)
        idle()
        assertTrue(service.coordinator.isRelayWakeLockHeld)
        assertTrue(ShadowPowerManager.getLatestWakeLock()?.isHeld == true)
        model.setAppActive(true)
        idle()
        assertFalse(service.coordinator.isRelayWakeLockHeld)
        assertFalse(ShadowPowerManager.getLatestWakeLock()?.isHeld == true)

        // Off: no other work, so the service stops at once.
        model.chat.groups.setBotRelayEnabled(false)
        idle()
        assertFalse("the relay off stops the service", service.coordinator.isForegroundActive)
        assertTrue(shadowOf(service).isStoppedBySelf)
        controller.destroy()

        // On again, then the notification's Turn Relay Off: the switch goes off and the service stops.
        model.chat.groups.setBotRelayEnabled(true)
        idle()
        val again = shadowOf(app).nextStartedService
        assertNotNull(again)
        val second = Robolectric.buildService(ActiveWorkService::class.java, again).create().startCommand(0, 2)
        idle()
        assertTrue(second.get().coordinator.isForegroundActive)
        second.get().onStartCommand(Intent(app, ActiveWorkService::class.java).setAction(ActiveWorkService.ACTION_RELAY_OFF), 0, 3)
        idle()
        assertFalse(model.chat.groups.state.value.relayEnabled)
        assertFalse(second.get().coordinator.isForegroundActive)
        second.destroy()
    }

    @Test
    fun theRelayHoldsSpecialUseWithoutLimitAndTurnsAddDataSync() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val updates = mutableListOf<BackgroundWorkSummary>()
        var stops = 0
        val acquisitions = mutableListOf<Long>()
        var releases = 0
        val notices = mutableListOf<String>()
        lateinit var coordinator: ActiveWorkCoordinator
        val types = mutableListOf<Int>()
        coordinator = ActiveWorkCoordinator(
            scope = scope,
            turnGraceMs = 40L,
            waitingHoldLimitMs = 120L,
            turnHoldLimitMs = 200L,
            relayWakeMs = 100L,
            onStartOrUpdateForeground = {
                updates += it
                types += ActiveWorkService.foregroundTypes(coordinator.holdsWork, it.relayOn)
            },
            onStopForegroundService = { stops += 1 },
            onAcquireWakeLock = { acquisitions += it },
            onReleaseWakeLock = { releases += 1 },
            onInterruptRunning = {},
            onPostNotice = { notices += it },
        )
        try {
            val relay = BackgroundWorkSummary(relayOn = true)
            // On screen: promoted at once, specialUse only, no wake lock.
            coordinator.onStateChanged(relay, appActive = true)
            assertTrue(coordinator.isForegroundActive)
            assertEquals(ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE, types.last())
            assertFalse(coordinator.isWakeLockHeld)

            // A turn while on screen is promoted (dataSync joins) while Android allows it, but holds no
            // wake lock and no limit yet: those are for the background.
            val s1 = SessionRef("g1", "s1")
            val turn = BackgroundWorkSummary(runningRefs = listOf(s1), gatewayNames = listOf("Work"), primaryRef = s1, relayOn = true)
            coordinator.onStateChanged(turn, appActive = true)
            assertTrue(coordinator.holdsWork)
            assertEquals(
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC or ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
                types.last(),
            )
            assertTrue(coordinator.activeTurnHolds.isEmpty())
            assertFalse(coordinator.isWakeLockHeld)
            assertEquals("1 session running (Work) · ${BackgroundWorkSummary.RELAY_TEXT}", updates.last().notificationText)

            // Off screen: the turn adds dataSync and its wake lock; the relay its own, re-armed before it lapses.
            coordinator.onStateChanged(turn, appActive = false)
            assertTrue(coordinator.holdsWork)
            assertEquals(
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC or ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
                types.last(),
            )
            assertTrue(coordinator.isRelayWakeLockHeld)
            val armed = acquisitions.size
            delay(130L)
            assertTrue("the relay's wake lock is re-armed", acquisitions.size > armed)

            // Stop from the notification ends the turns; the relay keeps the service, specialUse only.
            coordinator.stopFromUser()
            assertTrue(coordinator.isForegroundActive)
            assertFalse(coordinator.holdsWork)
            assertEquals(ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE, types.last())
            assertEquals(0, stops)

            // The dataSync cap (Android 15 onTimeout) does not end the relay either.
            coordinator.onStateChanged(BackgroundWorkSummary(waitingRefs = listOf(s1), relayOn = true), appActive = false)
            coordinator.onTimeout()
            assertTrue(coordinator.isForegroundActive)
            assertEquals(ActiveWorkCoordinator.STILL_WAITING_NOTICE, notices.last())

            // Relay off with nothing else held: the service stops at once and the wake lock goes.
            coordinator.onStateChanged(BackgroundWorkSummary(), appActive = false)
            assertFalse(coordinator.isForegroundActive)
            assertFalse(coordinator.isWakeLockHeld)
            assertEquals(1, stops)
            val released = releases
            delay(150L)
            assertEquals("no re-arm after the switch is off", released, releases)
        } finally {
            coordinator.close()
            scope.cancel()
        }
    }

    // MARK: - The Screen

    /**
     * The renderer reads the bitmap's real memory order (R G B A on devices; this host's Skia keeps
     * N32 as B G R A, which is why it is read rather than assumed) and the core is asked for it.
     */
    @Test
    fun theBitmapByteOrderIsReadFromThePlatform() {
        val format = ScreenFrameRenderer.nativeFormat
        val probe = android.graphics.Bitmap.createBitmap(1, 1, android.graphics.Bitmap.Config.ARGB_8888)
        probe.copyPixelsFromBuffer(java.nio.ByteBuffer.wrap(pixel(format, 0x12, 0x34, 0x56)))
        assertEquals(Color.rgb(0x12, 0x34, 0x56), probe.getPixel(0, 0))
    }

    @Test
    fun theRendererCopiesRgbaFramesIntoOneReusedBitmapAndFollowsAResize() {
        val canvas = ScreenCanvas()
        val renderer = ScreenFrameRenderer()
        // Red, green, blue, white, in the order the core is asked for.
        canvas.apply(update(2, 2, 0, 0, 2, 2, *colours(255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255)))
        val first = renderer.render(canvas)!!
        assertEquals(2 to 2, first.width to first.height)
        assertEquals(Color.RED, first.getPixel(0, 0))
        assertEquals(Color.GREEN, first.getPixel(1, 0))
        assertEquals(Color.BLUE, first.getPixel(0, 1))
        assertEquals(Color.WHITE, first.getPixel(1, 1))

        // A dirty region repaints in place: the same bitmap, the rest kept.
        canvas.apply(update(2, 2, 1, 1, 1, 1, *colours(0x12, 0x34, 0x56)))
        val second = renderer.render(canvas)!!
        assertSame("no bitmap per frame", first, second)
        assertEquals(Color.rgb(0x12, 0x34, 0x56), second.getPixel(1, 1))
        assertEquals(Color.RED, second.getPixel(0, 0))
        assertEquals(1, renderer.allocations)

        // A resize starts a new (black) picture at the new size.
        canvas.apply(update(3, 1, 2, 0, 1, 1, *colours(0, 0, 255)))
        val resized = renderer.render(canvas)!!
        assertNotSame(first, resized)
        assertEquals(3 to 1, resized.width to resized.height)
        assertEquals("unpainted is black", 0, resized.getPixel(0, 0) and 0xFFFFFF)
        assertEquals(Color.BLUE, resized.getPixel(2, 0))
        assertEquals(2, renderer.allocations)
    }

    @Test
    fun theScreenActivityDrawsRgbaFramesAndFollowsAResize() {
        val model = model()
        val key = BotScreenKey("g1", "work")
        val intent = BotScreenActivity.intent(app, key)
        assertEquals(key, BotScreenActivity.keyOf(intent))
        assertTrue(intent.flags and Intent.FLAG_ACTIVITY_NEW_DOCUMENT != 0)
        ActivityScenario.launch<BotScreenActivity>(intent).use { scenario ->
            compose.waitForIdle()
            // Not connected: the ladder says so.
            compose.onNodeWithText("Couldn’t read the screen").assertIsDisplayed()

            assertEquals("the activity asks for the bitmap's order", ScreenFrameRenderer.nativeFormat, model.chat.screens.pixelFormat)

            // Running (as a `display.status` event would say): the picture shows, under "Connecting…".
            scenario.onActivity { model.chat.screens.applyStatus(key, running()) }
            compose.waitForIdle()
            compose.onNodeWithText("work · Screen").assertIsDisplayed()
            compose.onNodeWithText("Bot in control").assertIsDisplayed()
            compose.onNodeWithText(":20 · 1280x800").assertIsDisplayed()

            // A solid red 4×2 frame: the drawn canvas is red inside the picture.
            scenario.onActivity { model.chat.screens.canvas(key).apply(solid(4, 2, 255, 0, 0)) }
            compose.waitForIdle()
            assertEquals(Color.RED, centre())

            // The screen is resized and repainted blue: the picture follows.
            scenario.onActivity { model.chat.screens.canvas(key).apply(solid(8, 6, 0, 0, 255)) }
            compose.waitForIdle()
            assertEquals(8 to 6, model.chat.screens.canvas(key).let { it.width to it.height })
            assertEquals(Color.BLUE, centre())

            // Leaving the screen closes it and forgets the picture.
            scenario.moveToState(androidx.lifecycle.Lifecycle.State.CREATED)
            assertTrue(model.chat.screens.screens.value[key] == null)
        }
    }

    /** A point inside the fitted picture, below the centred "Connecting…" overlay. */
    private fun centre(): Int {
        val image = compose.onNodeWithTag("screen-canvas").captureToImage().toPixelMap()
        return image[image.width / 2, image.height / 2 + image.width / 5].let {
            Color.argb((it.alpha * 255).toInt(), (it.red * 255).toInt(), (it.green * 255).toInt(), (it.blue * 255).toInt())
        }
    }

    private fun running() = DisplayStatus(
        profile = "work", supported = true, installed = true, missing = emptyList(), running = true, pid = 4242L,
        display = ":20", geometry = "1280x800", installCommand = null, browser = null, blocker = null,
        memoryAvailableMb = 4096L, memoryLimitMb = null, placement = "gateway",
        lease = DisplayLease(DisplayLeaseHolder.AGENT, null, 1.0, 1L, ""), profileKey = "/home/ana/.hermes/profiles/work",
    )

    private fun solid(width: Int, height: Int, r: Int, g: Int, b: Int): ScreenUpdate {
        val one = pixel(ScreenFrameRenderer.nativeFormat, r, g, b)
        val pixels = ByteArray(width * height * 4) { one[it % 4] }
        return ScreenUpdate(width.toUInt(), height.toUInt(), 0u, 0u, width.toUInt(), height.toUInt(), pixels)
    }

    /** One opaque pixel's bytes as the core writes them in [format]. */
    private fun pixel(format: tech.route.angelos.android.core.ScreenPixelFormat, r: Int, g: Int, b: Int): ByteArray =
        if (format == tech.route.angelos.android.core.ScreenPixelFormat.RGBA) {
            byteArrayOf(r.toByte(), g.toByte(), b.toByte(), 0xFF.toByte())
        } else {
            byteArrayOf(b.toByte(), g.toByte(), r.toByte(), 0xFF.toByte())
        }

    /** `r, g, b` triples as pixel bytes in the platform's order. */
    private fun colours(vararg rgb: Int): IntArray = rgb.toList().chunked(3).flatMap { (r, g, b) ->
        pixel(ScreenFrameRenderer.nativeFormat, r, g, b).map { it.toInt() and 0xFF }
    }.toIntArray()

    private fun update(fw: Int, fh: Int, x: Int, y: Int, w: Int, h: Int, vararg bytes: Int) = ScreenUpdate(
        fw.toUInt(), fh.toUInt(), x.toUInt(), y.toUInt(), w.toUInt(), h.toUInt(),
        ByteArray(bytes.size) { bytes[it].toByte() },
    )
}
