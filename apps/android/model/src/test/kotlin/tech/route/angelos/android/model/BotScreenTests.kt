package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.DisplayLeaseHolder
import tech.route.angelos.android.core.DisplayStatus
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ScreenPixelFormat
import tech.route.angelos.android.core.ScreenState
import tech.route.angelos.android.core.ScreenUpdate
import java.util.concurrent.Executors
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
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

/**
 * JVM port of `ScreenTests.swift`: Bot Screen, watch only (desktop `screen-pane.tsx`,
 * `screen-state.ts`): the state ladder, the stream's attach / detach, the event filter and the
 * picture, through the recording client double. Android asks the core for `R G B A` pixels.
 */
class BotScreenTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val key = BotScreenKey("g1", "work")

    private fun phase(model: AppModel): ScreenPhase? = model.chat.screens.screens.value[key]?.phase

    private fun state(model: AppModel): BotScreenState? = model.chat.screens.screens.value[key]

    /** Open the activity on a connected gateway with [status]; wait for the first read. */
    private suspend fun openWindow(fake: GroupsFakeGateway, model: AppModel, status: DisplayStatus?) {
        connect(model, "g1")
        if (status != null) fake.screenStatuses["g1/work"] = status
        model.chat.screens.opened(key)
        eventually("the status read", fake) { phase(model) != ScreenPhase.Checking }
    }

    private fun lease(holder: DisplayLeaseHolder, epoch: Long, profile: String = "work"): String =
        """{"profile_key": "/home/ana/.hermes/profiles/$profile", "lease": {"holder": "${if (holder == DisplayLeaseHolder.HUMAN) "human" else "agent"}", """ +
            """"viewer_id": null, "viewer_hash": "a1b2c3d4e5f6", "since": 2.0, "epoch": $epoch, "reason": "Log in, please"}}"""

    private fun statusEvent(status: DisplayStatus): String =
        """{"profile": "${status.profile}", "supported": ${status.supported}, "installed": ${status.installed}, "missing": [], """ +
            """"running": ${status.running}, "geometry": "${status.geometry}", "lease": {"holder": "agent", "viewer_id": null, """ +
            """"since": 1.0, "epoch": ${status.lease.epoch}, "reason": ""}, "profile_key": "${status.profileKey}"}"""

    private fun gatewayEvent(model: AppModel, gatewayId: String, type: String, payload: String) =
        model.apply(BridgeEvent.Gateway(gatewayId, type, payload))

    // MARK: - The ladder

    /**
     * Desktop's order: an older Hermes, then no screen on the host, not installed (the command to
     * run), off (the blocker), then the stream's own states.
     */
    @Test
    fun testTheLadderFollowsDesktopsOrder() {
        var state = BotScreenState()
        assertEquals(ScreenPhase.Checking, state.phase)
        state = state.copy(statusError = "G1 is not connected.")
        assertEquals(ScreenPhase.Failed("G1 is not connected."), state.phase)
        state = state.copy(status = GroupsFakeGateway.displayStatus(supported = false))
        assertEquals(ScreenPhase.Unsupported, state.phase)
        state = state.copy(status = GroupsFakeGateway.displayStatus(running = false, installed = false))
        assertEquals(ScreenPhase.NotInstalled("sudo apt-get install -y tigervnc-standalone-server xfce4"), state.phase)
        state = state.copy(status = GroupsFakeGateway.displayStatus(running = false, blocker = "Only 312 MB free."))
        assertEquals(ScreenPhase.Off("Only 312 MB free."), state.phase)
        state = state.copy(status = GroupsFakeGateway.displayStatus())
        assertEquals(ScreenPhase.Connecting, state.phase)
        state = state.copy(stream = ScreenStream.Live(1280, 800))
        assertEquals(ScreenPhase.Live, state.phase)
        state = state.copy(stream = ScreenStream.Ended("Screen stream ended", 1006u))
        assertEquals(ScreenPhase.Ended("Screen stream ended"), state.phase)
        state = state.copy(unavailable = true)
        assertEquals("an older Hermes wins over everything", ScreenPhase.NeedsNewerHermes, state.phase)

        assertEquals(":20 · 1280x800", ScreenRules.displayLabel(GroupsFakeGateway.displayStatus()))
        assertNull(ScreenRules.displayLabel(GroupsFakeGateway.displayStatus(running = false)))
        assertEquals("Bot in control", ScreenRules.controlLabel(GroupsFakeGateway.displayStatus(holder = DisplayLeaseHolder.AGENT).lease))
        assertEquals("Someone has control", ScreenRules.controlLabel(GroupsFakeGateway.displayStatus(holder = DisplayLeaseHolder.HUMAN).lease))
    }

    /** -32601: the bot's Hermes predates Screen. Nothing is observed. */
    @Test
    fun testAnOlderHermesNeedsANewerOne() = withModel { fake, model ->
        fake.fail["displayStatus"] = HermesException.Rpc(-32601L, "method not found")
        openWindow(fake, model, null)
        assertEquals(ScreenPhase.NeedsNewerHermes, phase(model))
        assertTrue(fake.calls("openBotScreen").isEmpty())
    }

    @Test
    fun testAMissingInstallShowsTheCommandAndNoStream() = withModel { fake, model ->
        openWindow(fake, model, GroupsFakeGateway.displayStatus(running = false, installed = false))
        val phase = phase(model)
        assertTrue("$phase", phase is ScreenPhase.NotInstalled && phase.command?.contains("tigervnc") == true)
        assertTrue(fake.calls("openBotScreen").isEmpty())
    }

    /**
     * Off: Start runs `display.start` and the stream follows; a blocker keeps Start from sending,
     * and a refused start shows the gateway's own words.
     */
    @Test
    fun testAStoppedScreenStartsAndABlockerOrARefusalIsShown() = withModel { fake, model ->
        val screens = model.chat.screens
        openWindow(fake, model, GroupsFakeGateway.displayStatus(running = false))
        assertEquals(ScreenPhase.Off(null), phase(model))
        screens.start(key)
        assertEquals(listOf("displayStart work"), fake.calls("displayStart"))
        eventually("the stream opened", fake) { fake.calls("openBotScreen").size == 1 }
        assertEquals(ScreenPhase.Connecting, phase(model))

        screens.closed(key)
        fake.screenStatuses["g1/work"] = GroupsFakeGateway.displayStatus(running = false, blocker = "Only 312 MB free.")
        screens.opened(key)
        eventually("the blocker", fake) { phase(model) == ScreenPhase.Off("Only 312 MB free.") }
        screens.start(key)
        assertEquals("a blocker means no start", 1, fake.calls("displayStart").size)

        fake.screenStatuses["g1/work"] = GroupsFakeGateway.displayStatus(running = false)
        screens.refreshStatus(key)
        fake.fail["displayStart"] = HermesException.Rpc(5300L, "Bot Desktop runs on Linux gateway hosts only")
        screens.start(key)
        assertEquals("Bot Desktop runs on Linux gateway hosts only", state(model)?.actionError)
        assertEquals(false, state(model)?.starting)
    }

    // MARK: - The stream

    /**
     * A running screen attaches by itself (asking the core for `R G B A`); the core's states and
     * frames drive the activity; closing it closes the stream.
     */
    @Test
    fun testARunningScreenAttachesShowsItsFramesAndClosesWithTheWindow() = withModel { fake, model ->
        openWindow(fake, model, GroupsFakeGateway.displayStatus())
        eventually("the stream opened", fake) { fake.screens.size == 1 }
        assertEquals(ScreenPhase.Connecting, phase(model))
        val (listener, handle) = fake.screens[0]
        eventually("the RGBA order asked for", fake) { handle.format == ScreenPixelFormat.RGBA }
        listener.onScreenState(ScreenState.Live(4u, 2u))
        eventually("live", fake) { phase(model) == ScreenPhase.Live }
        assertEquals(ScreenStream.Live(4, 2), state(model)?.stream)

        // A full frame, then a dirty region: the canvas keeps the rest.
        listener.onScreenFrame(ScreenUpdate(4u, 2u, 0u, 0u, 4u, 2u, ByteArray(4 * 2 * 4)))
        listener.onScreenFrame(ScreenUpdate(4u, 2u, 2u, 1u, 2u, 1u, bytes(9, 8, 7, 255, 6, 5, 4, 255)))
        val canvas = model.chat.screens.canvas(key)
        eventually("the frames painted", fake) { canvas.pixel(3, 1) == listOf(6, 5, 4, 255) }
        assertEquals(listOf(9, 8, 7, 255), canvas.pixel(2, 1))
        assertEquals(listOf(0, 0, 0, 0), canvas.pixel(0, 0))
        assertEquals(listOf(4, 2), listOf(canvas.width, canvas.height))
        assertEquals("two painted updates", 2, canvas.revision.value)

        model.chat.screens.closed(key)
        assertEquals("closing the activity closes the stream (1000)", 1, handle.closes)
        assertNull(state(model))
        // A late callback after close changes nothing.
        listener.onScreenState(ScreenState.Live(4u, 2u))
        delay(30)
        assertNull(state(model))
    }

    /**
     * An ended stream re-reads the status: still running shows the end and Reconnect (which starts
     * over on the same handle); stopped shows "Screen is off".
     */
    @Test
    fun testAnEndedStreamRereadsTheStatusAndReconnectStartsOver() = withModel { fake, model ->
        openWindow(fake, model, GroupsFakeGateway.displayStatus())
        eventually("the stream opened", fake) { fake.screens.size == 1 }
        eventually("the handle kept", fake) { model.chat.screens.tasks.handles[key] != null }
        val (listener, handle) = fake.screens[0]
        val reads = fake.calls("displayStatus").size
        listener.onScreenState(ScreenState.Ended("Screen stream ended: the connection was lost", null))
        eventually("the status re-read", fake) { fake.calls("displayStatus").size == reads + 1 }
        eventually("the end shown", fake) { phase(model) == ScreenPhase.Ended("Screen stream ended: the connection was lost") }
        model.chat.screens.reconnect(key)
        assertEquals(1, handle.reconnects)
        assertEquals(ScreenPhase.Connecting, phase(model))

        fake.screenStatuses["g1/work"] = GroupsFakeGateway.displayStatus(running = false)
        listener.onScreenState(ScreenState.Ended("The bot's screen is not running.", 4001u))
        eventually("off", fake) { phase(model) == ScreenPhase.Off(null) }
        assertEquals("a stopped screen's stream is closed", 1, handle.closes)
    }

    /**
     * The gateway came back: a stream that is not live observes again (a new stream); a live one
     * keeps going.
     */
    @Test
    fun testAGatewayReconnectObservesAgainUnlessTheStreamIsLive() = withModel { fake, model ->
        openWindow(fake, model, GroupsFakeGateway.displayStatus())
        eventually("the stream opened", fake) { fake.screens.size == 1 }
        eventually("the handle kept", fake) { model.chat.screens.tasks.handles[key] != null }
        val (listener, first) = fake.screens[0]
        listener.onScreenState(ScreenState.Ended("Screen stream ended", null))
        eventually("ended", fake) { state(model)?.stream == ScreenStream.Ended("Screen stream ended", null) }

        redial(model)
        eventually("a new stream", fake) { fake.screens.size == 2 }
        assertEquals(1, first.closes)
        val (second, secondHandle) = fake.screens[1]
        second.onScreenState(ScreenState.Live(1280u, 800u))
        eventually("live", fake) { phase(model) == ScreenPhase.Live }

        val reads = fake.calls("displayStatus").size
        redial(model)
        eventually("the status re-read", fake) { fake.calls("displayStatus").size > reads }
        assertEquals("a live stream is left alone", 2, fake.screens.size)
        assertEquals(0, secondHandle.closes)
    }

    // MARK: - Events

    /**
     * `display.lease` / `display.status` count only for the activity's profile key on its own
     * gateway; an older lease epoch is dropped; a status saying the screen stopped closes the stream.
     */
    @Test
    fun testStatusAndLeaseEventsAreFilteredByProfileKeyAndGateway() = withModel { fake, model ->
        openWindow(fake, model, GroupsFakeGateway.displayStatus(epoch = 2))
        connect(model, "g2")
        eventually("the stream opened", fake) { fake.screens.size == 1 }
        eventually("the handle kept", fake) { model.chat.screens.tasks.handles[key] != null }
        val handle = fake.screens[0].second

        gatewayEvent(model, "g1", "display.lease", lease(DisplayLeaseHolder.HUMAN, 9, profile = "play"))
        gatewayEvent(model, "g2", "display.lease", lease(DisplayLeaseHolder.HUMAN, 9))
        assertEquals("another screen's, another gateway's", "Bot in control", ScreenRules.controlLabel(state(model)?.lease))

        gatewayEvent(model, "g1", "display.lease", lease(DisplayLeaseHolder.HUMAN, 3))
        assertEquals(3L, state(model)?.lease?.epoch)
        assertEquals("Someone has control", ScreenRules.controlLabel(state(model)?.lease))
        assertEquals("Log in, please", state(model)?.lease?.reason)
        gatewayEvent(model, "g1", "display.lease", lease(DisplayLeaseHolder.AGENT, 1))
        assertEquals("an older epoch is about the past", DisplayLeaseHolder.HUMAN, state(model)?.lease?.holder)

        val stopped = GroupsFakeGateway.displayStatus(running = false, epoch = 3)
        gatewayEvent(model, "g2", "display.status", statusEvent(stopped))
        assertEquals(0, handle.closes)
        gatewayEvent(model, "g1", "display.status", statusEvent(stopped))
        assertEquals(ScreenPhase.Off(null), phase(model))
        assertEquals(1, handle.closes)

        // Started elsewhere (CLI, another desktop): the activity attaches by itself.
        gatewayEvent(model, "g1", "display.status", statusEvent(GroupsFakeGateway.displayStatus(epoch = 3)))
        eventually("a new stream", fake) { fake.screens.size == 2 }
    }

    /** A read overtaken by an event is a slower answer about the past and is dropped. */
    @Test
    fun testAStatusReadOvertakenByAnEventIsDropped() = withModel { fake, model ->
        openWindow(fake, model, GroupsFakeGateway.displayStatus(running = false))
        fake.screenStatusDelayMs = 100
        val reads = fake.calls("displayStatus").size
        val read = async { model.chat.screens.refreshStatus(key) }
        eventually("the read on its way", fake) { fake.calls("displayStatus").size == reads + 1 }
        gatewayEvent(model, "g1", "display.status", statusEvent(GroupsFakeGateway.displayStatus()))
        read.await()
        assertEquals("the stopped answer was about the past", true, state(model)?.status?.running)
        eventually("the stream opened", fake) { fake.screens.size == 1 }
    }

    // MARK: - The picture

    @Test
    fun testTheCanvasPaintsRegionsAndStartsOverOnANewSize() {
        val canvas = ScreenCanvas()
        canvas.apply(ScreenUpdate(2u, 2u, 0u, 0u, 2u, 2u, bytes(1, 1, 1, 255, 2, 2, 2, 255, 3, 3, 3, 255, 4, 4, 4, 255)))
        assertEquals(listOf(4, 4, 4, 255), canvas.pixel(1, 1))
        canvas.apply(ScreenUpdate(2u, 2u, 1u, 0u, 1u, 1u, bytes(9, 9, 9, 255)))
        assertEquals(listOf(9, 9, 9, 255), canvas.pixel(1, 0))
        assertEquals(listOf(3, 3, 3, 255), canvas.pixel(0, 1))
        // A region that does not fit, or whose bytes do not match, is ignored.
        canvas.apply(ScreenUpdate(2u, 2u, 1u, 1u, 2u, 1u, ByteArray(8)))
        canvas.apply(ScreenUpdate(2u, 2u, 0u, 0u, 1u, 1u, ByteArray(3)))
        assertEquals(listOf(4, 4, 4, 255), canvas.pixel(1, 1))
        assertEquals("only the painted updates count", 2, canvas.revision.value)
        val before = canvas.pixels
        canvas.apply(ScreenUpdate(3u, 1u, 0u, 0u, 3u, 1u, ByteArray(12)))
        assertEquals(listOf(3, 1), listOf(canvas.width, canvas.height))
        assertTrue("a new size starts a new buffer", before !== canvas.pixels)
        assertEquals(listOf(0, 0, 0, 0), canvas.pixel(2, 0))
        val same = canvas.pixels
        canvas.apply(ScreenUpdate(3u, 1u, 1u, 0u, 1u, 1u, bytes(5, 6, 7, 255)))
        assertTrue("the same size paints in place", same === canvas.pixels)
    }

    // MARK: - Harness

    /**
     * The socket drops and comes back. `AppModel` hands connection changes on through a conflating
     * `StateFlow`, so each state gets a turn of the dispatcher (a real redial waits its backoff).
     */
    private suspend fun redial(model: AppModel) {
        model.apply(BridgeEvent.Connection("g1", ConnectionStatus.Reconnecting(1u, 10uL, "dropped")))
        delay(20)
        model.apply(BridgeEvent.Connection("g1", ConnectionStatus.Connected))
    }

    private fun bytes(vararg values: Int) = ByteArray(values.size) { values[it].toByte() }

    private suspend fun connect(model: AppModel, id: String) {
        model.addGateway(remoteGateway(id, "wss://gw.example/api/ws").copy(name = id.uppercase(), isActive = false))
        eventually("$id connected", null) { model.stateFor(id) == ConnectionState.Connected }
    }

    private suspend fun eventually(what: String, fake: GroupsFakeGateway?, condition: () -> Boolean) {
        repeat(400) {
            if (condition()) return
            delay(5)
        }
        assertTrue("timed out waiting for $what; calls: ${fake?.calls}", condition())
    }

    private fun withModel(block: suspend CoroutineScope.(GroupsFakeGateway, AppModel) -> Unit) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.newFolder().absolutePath)
                val core = HermesClient(manager)
                val fake = GroupsFakeGateway(core)
                val model = AppModel(manager, fake, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                try {
                    withTimeout(15_000) { block(fake, model) }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }
}
