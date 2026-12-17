package tech.route.angelos.android.model

import tech.route.angelos.android.core.BotScreen
import tech.route.angelos.android.core.DisplayEvent
import tech.route.angelos.android.core.DisplayLease
import tech.route.angelos.android.core.DisplayLeaseHolder
import tech.route.angelos.android.core.DisplayStatus
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.ScreenListener
import tech.route.angelos.android.core.ScreenPixelFormat
import tech.route.angelos.android.core.ScreenState
import tech.route.angelos.android.core.ScreenUpdate
import tech.route.angelos.android.core.displayEventForScreen
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/*
 * Bot Screen, watch only (`HermesAppModel+Screen.swift`; desktop `plugins/hermes-bots/screen-pane.tsx`,
 * `screen-state.ts`): one Screen activity per bot shows its headless desktop on the gateway host.
 * The gateway owns the runtime and the lease; this is a cache of it. No input is ever sent, and
 * nothing here installs, stops or takes over the screen.
 */

/** The bot a Screen activity watches (its intent's value). */
data class BotScreenKey(val gatewayId: String, val profile: String) {
    /** `RosterBot.id`. */
    val botId: String get() = "$gatewayId::$profile"
}

/** The stream, as the activity paints it. */
sealed interface ScreenStream {
    data object Idle : ScreenStream
    data object Connecting : ScreenStream
    data class Live(val width: Int, val height: Int) : ScreenStream
    data class Ended(val reason: String, val code: UShort?) : ScreenStream

    val isLive: Boolean get() = this is Live
}

/** What the activity shows: desktop's ladder, top first (`screen-pane.tsx:420-470`). */
sealed interface ScreenPhase {
    /** The first status read is on its way. */
    data object Checking : ScreenPhase
    /** The status could not be read (the gateway is not connected, an error). */
    data class Failed(val message: String) : ScreenPhase
    /** `display.status` is not a method there (-32601). */
    data object NeedsNewerHermes : ScreenPhase
    data object Unsupported : ScreenPhase
    data class NotInstalled(val command: String?) : ScreenPhase
    data class Off(val blocker: String?) : ScreenPhase
    data object Connecting : ScreenPhase
    data object Live : ScreenPhase
    data class Ended(val reason: String) : ScreenPhase
}

/** One Screen activity's state. */
data class BotScreenState(
    val status: DisplayStatus? = null,
    /** The newest lease seen (`display.lease` events and status reads; never an older epoch). */
    val lease: DisplayLease? = null,
    val unavailable: Boolean = false,
    val statusError: String? = null,
    /** A refused Start, shown under the button. */
    val actionError: String? = null,
    val stream: ScreenStream = ScreenStream.Idle,
    val starting: Boolean = false,
) {
    val phase: ScreenPhase get() = ScreenRules.phase(this)
}

object ScreenRules {
    fun phase(s: BotScreenState): ScreenPhase {
        if (s.unavailable) return ScreenPhase.NeedsNewerHermes
        val status = s.status ?: return s.statusError?.let { ScreenPhase.Failed(it) } ?: ScreenPhase.Checking
        if (!status.supported) return ScreenPhase.Unsupported
        if (!status.installed) return ScreenPhase.NotInstalled(status.installCommand)
        if (!status.running) return ScreenPhase.Off(status.blocker)
        return when (val stream = s.stream) {
            is ScreenStream.Live -> ScreenPhase.Live
            is ScreenStream.Ended -> ScreenPhase.Ended(stream.reason)
            ScreenStream.Idle, ScreenStream.Connecting -> ScreenPhase.Connecting
        }
    }

    /** The toolbar's control badge: a watcher never holds the lease, so a human is someone else. */
    fun controlLabel(lease: DisplayLease?): String =
        if (lease?.holder == DisplayLeaseHolder.HUMAN) "Someone has control" else "Bot in control"

    /** `display · geometry` (`:20 · 1280x800`). */
    fun displayLabel(status: DisplayStatus?): String? {
        if (status == null || !status.running) return null
        val parts = listOfNotNull(status.display, status.geometry.ifEmpty { null })
        return if (parts.isEmpty()) null else parts.joinToString(" · ")
    }

    /** A lease older than the one held is a slower message about the past (`isOlderLease`). */
    fun accepts(next: DisplayLease, held: DisplayLease?): Boolean = held?.let { next.epoch >= it.epoch } ?: true

    /** The gateway's own words for a `display.*` refusal (5300 + message). */
    fun message(error: Exception): String =
        if (error is HermesException.Rpc && error.message.isNotEmpty()) error.message else error.chatMessage()

    fun isMethodMissing(error: Exception): Boolean = error is HermesException.Rpc && error.code == -32601L
}

/**
 * The screen's picture: the core's dirty regions painted into one buffer in the order the app
 * asked the core for ([BotScreens.pixelFormat]: `R G B A`, an Android `ARGB_8888` bitmap's). Kept
 * apart from [BotScreens.screens] so ~15 frames a second redraw only the picture; the renderer
 * copies [pixels] into one reused bitmap on each new [revision].
 */
class ScreenCanvas {
    private val _revision = MutableStateFlow(0)
    /** Bumped by every painted update. */
    val revision: StateFlow<Int> = _revision.asStateFlow()
    var width: Int = 0
        private set
    var height: Int = 0
        private set
    /** `width × height × 4` bytes, rows packed; replaced (not resized) when the frame size changes. */
    var pixels: ByteArray = ByteArray(0)
        private set

    /** Paint one update; a new frame size starts a new (black) buffer. */
    fun apply(update: ScreenUpdate) {
        val fw = update.frameWidth.toInt()
        val fh = update.frameHeight.toInt()
        val x = update.x.toInt()
        val y = update.y.toInt()
        val w = update.width.toInt()
        val h = update.height.toInt()
        if (fw <= 0 || fh <= 0 || x + w > fw || y + h > fh || update.pixels.size != w * h * 4) return
        if (fw != width || fh != height) {
            width = fw
            height = fh
            pixels = ByteArray(fw * fh * 4)
        }
        val rowBytes = w * 4
        for (row in 0 until h) {
            System.arraycopy(update.pixels, row * rowBytes, pixels, ((y + row) * fw + x) * 4, rowBytes)
        }
        _revision.update { it + 1 }
    }

    fun clear() {
        width = 0
        height = 0
        pixels = ByteArray(0)
        _revision.update { it + 1 }
    }

    /** The four bytes at `(x, y)`, in the buffer's order (tests). */
    fun pixel(x: Int, y: Int): List<Int> {
        if (x >= width || y >= height) return emptyList()
        val at = (y * width + x) * 4
        return (at until at + 4).map { pixels[it].toInt() and 0xFF }
    }
}

/** One callback of a screen stream, as a value that crosses onto the model's dispatcher. */
sealed interface ScreenBridgeEvent {
    data class State(val state: ScreenState) : ScreenBridgeEvent
    data class Status(val status: DisplayStatus) : ScreenBridgeEvent
    data class Frame(val update: ScreenUpdate) : ScreenBridgeEvent
}

/**
 * The [ScreenListener] handed to `openBotScreen`. Rust calls it from background tasks, so it only
 * enqueues; the model drains [events] on its own dispatcher, in order.
 */
class ScreenBridge : ScreenListener {
    val events = Channel<ScreenBridgeEvent>(Channel.UNLIMITED)

    fun finish() {
        events.close()
    }

    override fun onScreenState(state: ScreenState) {
        events.trySend(ScreenBridgeEvent.State(state))
    }

    override fun onScreenStatus(status: DisplayStatus) {
        events.trySend(ScreenBridgeEvent.Status(status))
    }

    override fun onScreenFrame(update: ScreenUpdate) {
        events.trySend(ScreenBridgeEvent.Frame(update))
    }
}

/** Bookkeeping the views never read (`HermesAppModel+Screen.swift:196-208`). */
class ScreenTasks {
    internal val handles = mutableMapOf<BotScreenKey, BotScreen>()
    internal val bridges = mutableMapOf<BotScreenKey, ScreenBridge>()
    internal val drains = mutableMapOf<BotScreenKey, Job>()
    internal val canvases = mutableMapOf<BotScreenKey, ScreenCanvas>()
    /**
     * Bumped by every authoritative status (an event, a start, an observe): a read answered after
     * one of those is about the past (desktop `beginScreenStatusRequest`).
     */
    internal val statusGeneration = mutableMapOf<BotScreenKey, Int>()
    /** Bumped by every attach and detach: a late `openBotScreen` answer is closed at once. */
    internal val attachGeneration = mutableMapOf<BotScreenKey, Int>()
}

/** Every Screen activity's state (`HermesAppModel+Screen.swift:210-409`). */
class BotScreens internal constructor(private val chat: ChatController) {
    private val client get() = chat.client
    private val _screens = MutableStateFlow<Map<BotScreenKey, BotScreenState>>(emptyMap())
    val screens: StateFlow<Map<BotScreenKey, BotScreenState>> = _screens.asStateFlow()
    val tasks = ScreenTasks()

    /**
     * The byte order every stream is asked for (`BotScreen.setPixelFormat`): the memory order of
     * the bitmap the app draws into, so frames are copied in as they come. The app sets it from
     * the platform (`ScreenFrameRenderer.nativeFormat`) before a Screen opens.
     */
    var pixelFormat: ScreenPixelFormat = ScreenPixelFormat.RGBA

    private fun state(key: BotScreenKey): BotScreenState? = _screens.value[key]

    private fun change(key: BotScreenKey, block: (BotScreenState) -> BotScreenState) {
        _screens.update { all -> all[key]?.let { all + (key to block(it)) } ?: all }
    }

    fun key(bot: RosterBot): BotScreenKey = BotScreenKey(bot.gatewayId, bot.name)

    /** "<bot> · Screen". */
    fun title(key: BotScreenKey): String = "${chat.bot(key.botId)?.let { chat.botDisplayName(it) } ?: key.profile} · Screen"

    fun canvas(key: BotScreenKey): ScreenCanvas = tasks.canvases.getOrPut(key) { ScreenCanvas() }

    // MARK: - Activity lifecycle

    /** A Screen activity came on screen: read the status (the stream follows it). */
    fun opened(key: BotScreenKey) {
        if (state(key) == null) _screens.update { it + (key to BotScreenState()) }
        chat.onModel { refreshStatus(key) }
    }

    /** The activity left the screen: close the stream (1000) and forget the screen. */
    fun closed(key: BotScreenKey) {
        detach(key)
        _screens.update { it - key }
        tasks.canvases.remove(key)
        tasks.statusGeneration.remove(key)
        tasks.attachGeneration.remove(key)
    }

    fun closeAll() {
        for (key in _screens.value.keys.toList()) closed(key)
    }

    // MARK: - Status

    /** `display.status` for the activity's bot. A reply overtaken by an event or a start is dropped. */
    suspend fun refreshStatus(key: BotScreenKey) {
        if (state(key) == null) return
        if (!chat.isConnected(key.gatewayId)) {
            if (state(key)?.status == null) {
                val name = chat.gateways().firstOrNull { it.id == key.gatewayId }?.name ?: key.gatewayId
                change(key) { it.copy(statusError = "$name is not connected.") }
            }
            return
        }
        val request = (tasks.statusGeneration[key] ?: 0) + 1
        tasks.statusGeneration[key] = request
        try {
            val status = client.displayStatus(key.gatewayId, key.profile)
            if (tasks.statusGeneration[key] != request) return
            applyStatus(key, status, authoritative = false)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (state(key) == null || tasks.statusGeneration[key] != request) return
            if (ScreenRules.isMethodMissing(e)) {
                // Older Hermes: nothing to check, ever (`setScreenUnavailable`).
                change(key) { it.copy(unavailable = true) }
                detach(key)
            } else {
                change(key) { it.copy(statusError = ScreenRules.message(e)) }
            }
        }
    }

    fun launchRefreshStatus(key: BotScreenKey): Job = chat.onModel { refreshStatus(key) }

    /**
     * Take a status snapshot (`setScreenStatus`), keeping the newer lease, then attach or detach
     * the stream to match it. [authoritative] (an event, a start, an observe) drops the reads still
     * in flight.
     */
    fun applyStatus(key: BotScreenKey, status: DisplayStatus, authoritative: Boolean = true) {
        if (state(key) == null) return
        if (authoritative) tasks.statusGeneration[key] = (tasks.statusGeneration[key] ?: 0) + 1
        change(key) { s ->
            s.copy(
                status = status,
                statusError = null,
                unavailable = false,
                lease = if (ScreenRules.accepts(status.lease, s.lease)) status.lease else s.lease,
            )
        }
        reconcileStream(key)
    }

    /** Running: attach once (a stream that ended waits for Reconnect). Not running: detach. */
    private fun reconcileStream(key: BotScreenKey) {
        val s = state(key) ?: return
        val status = s.status ?: return
        val wanted = status.supported && status.installed && status.running
        if (wanted && s.stream == ScreenStream.Idle) {
            attach(key)
        } else if (!wanted && s.stream != ScreenStream.Idle) {
            detach(key)
        }
    }

    /**
     * Start the bot's screen (`display.start`, which blocks until it is up). Refused while the
     * status names a blocker; a refusal shows the gateway's words.
     */
    suspend fun start(key: BotScreenKey) {
        val s = state(key) ?: return
        if (s.starting || s.status?.blocker != null) return
        change(key) { it.copy(starting = true, actionError = null) }
        try {
            val status = client.displayStart(key.gatewayId, key.profile)
            change(key) { it.copy(starting = false) }
            applyStatus(key, status)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            change(key) { it.copy(starting = false, actionError = ScreenRules.message(e)) }
        }
    }

    fun launchStart(key: BotScreenKey): Job = chat.onModel { start(key) }

    // MARK: - The stream

    /** Open the stream (a fresh `display.observe` each time, in the core), in [pixelFormat]. */
    fun attach(key: BotScreenKey) {
        detach(key)
        if (state(key) == null || !chat.isConnected(key.gatewayId)) return
        change(key) { it.copy(stream = ScreenStream.Connecting) }
        val generation = (tasks.attachGeneration[key] ?: 0) + 1
        tasks.attachGeneration[key] = generation
        val bridge = ScreenBridge()
        tasks.bridges[key] = bridge
        tasks.drains[key] = chat.onModel {
            for (event in bridge.events) streamEvent(key, event, bridge)
        }
        chat.onModel {
            try {
                val handle = client.openBotScreen(key.gatewayId, key.profile, bridge)
                if (tasks.attachGeneration[key] != generation || state(key) == null) {
                    handle.closeStream()
                    return@onModel
                }
                handle.setPixelFormat(pixelFormat)
                tasks.handles[key] = handle
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (tasks.attachGeneration[key] != generation) return@onModel
                change(key) { it.copy(stream = ScreenStream.Ended(e.chatMessage(), null)) }
            }
        }
    }

    /** Close the stream (WebSocket 1000) and stop listening to it. */
    fun detach(key: BotScreenKey) {
        tasks.attachGeneration[key] = (tasks.attachGeneration[key] ?: 0) + 1
        tasks.handles.remove(key)?.closeStream()
        tasks.bridges.remove(key)?.finish()
        tasks.drains.remove(key)?.cancel()
        if (state(key)?.stream.let { it != null && it != ScreenStream.Idle }) {
            change(key) { it.copy(stream = ScreenStream.Idle) }
        }
    }

    /** The Reconnect button: start over with a fresh ticket. */
    fun reconnect(key: BotScreenKey) {
        if (state(key) == null) return
        change(key) { it.copy(actionError = null) }
        val handle = tasks.handles[key]
        if (handle != null) {
            change(key) { it.copy(stream = ScreenStream.Connecting) }
            handle.reconnect()
        } else {
            attach(key)
        }
    }

    private fun streamEvent(key: BotScreenKey, event: ScreenBridgeEvent, bridge: ScreenBridge) {
        if (state(key) == null || tasks.bridges[key] !== bridge) return
        when (event) {
            is ScreenBridgeEvent.State -> when (val s = event.state) {
                ScreenState.Connecting -> change(key) { it.copy(stream = ScreenStream.Connecting) }
                is ScreenState.Live -> change(key) { it.copy(stream = ScreenStream.Live(s.width.toInt(), s.height.toInt())) }
                is ScreenState.Ended -> {
                    change(key) { it.copy(stream = ScreenStream.Ended(s.reason, s.code)) }
                    // Every end re-reads the status: a 4001 means the screen stopped (desktop `refresh()`).
                    chat.onModel { refreshStatus(key) }
                }
            }
            is ScreenBridgeEvent.Status -> applyStatus(key, event.status)
            is ScreenBridgeEvent.Frame -> canvas(key).apply(event.update)
        }
    }

    // MARK: - Events

    /**
     * `display.status` / `display.lease` from [gatewayId], for every Screen activity on it whose
     * last status named the event's `profile_key` (desktop `isEventForBotScreen`).
     */
    internal fun gatewayEvent(gatewayId: String, type: String, payloadJson: String) {
        for ((key, s) in _screens.value) {
            if (key.gatewayId != gatewayId) continue
            val profileKey = s.status?.profileKey ?: continue
            when (val event = displayEventForScreen(type, payloadJson, profileKey, s.lease?.epoch)) {
                is DisplayEvent.Status -> applyStatus(key, event.status)
                is DisplayEvent.Lease -> change(key) { it.copy(lease = event.lease) }
                null -> Unit
            }
        }
    }

    /**
     * The gateway came back: re-read each activity's status, and observe again for any stream
     * that is not live (a live one rides its own socket and kept going).
     */
    internal fun gatewayConnected(gatewayId: String) {
        for ((key, s) in _screens.value) {
            if (key.gatewayId != gatewayId) continue
            if (!s.stream.isLive && s.stream != ScreenStream.Idle) detach(key)
            chat.onModel { refreshStatus(key) }
        }
    }
}
