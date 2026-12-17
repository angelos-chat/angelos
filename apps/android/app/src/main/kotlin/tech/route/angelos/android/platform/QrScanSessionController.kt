package tech.route.angelos.android.platform

import tech.route.angelos.android.core.P2pPairingInput
import tech.route.angelos.android.core.P2pPairingInputException
import tech.route.angelos.android.core.parseP2pPairingInput
import tech.route.angelos.android.model.formatUserError
import java.util.concurrent.atomic.AtomicReference

/** Outcome of analyzing a single live camera frame inside [QrScanSessionController]. */
sealed interface QrScanFrameOutcome {
    /** Frame was dropped because a valid code was already accepted, scanner was dismissed, or lifecycle changed. */
    data object Dropped : QrScanFrameOutcome

    /** No QR code detected in the frame. */
    data object NoCode : QrScanFrameOutcome

    /** Valid Hermes pairing input decoded and latched; camera unbind has been triggered. */
    class Valid(val input: P2pPairingInput) : QrScanFrameOutcome {
        override fun toString(): String =
            "QrScanFrameOutcome.Valid(inviteId=${input.preview.inviteId}, fromLink=${input.fromLink}, secret=<redacted>)"
    }

    /** A QR code was detected, but it is not a Hermes pairing link or invite code (localized in UI, no echo). */
    data object NotHermes : QrScanFrameOutcome

    /** A Hermes-like QR code failed validation with a fixed static message from core (never echoes content). */
    data class InvalidPairing(val message: String) : QrScanFrameOutcome

    /** Unexpected parser failure mapped in UI to a localized fallback string (never echoes content). */
    data object InvalidFallback : QrScanFrameOutcome

    /** Same invalid QR error suppressed during dedup window to avoid status/TalkBack spam. */
    data object DuplicateInvalidSuppressed : QrScanFrameOutcome
}

/**
 * Thread-safe session gate coordinating CameraX `ImageAnalysis` frame decoding, camera unbinding,
 * invalid-code deduplication, and generation-verified late-frame dropping (D3 / D8).
 *
 * Invariants:
 * - Holds lifecycle mode and a monotonic session `generation` inside a single [AtomicReference].
 * - Invalidates the generation on background (`ON_PAUSE`), stop (`ON_STOP`), resume (`ON_RESUME`),
 *   valid-code completion, and dismiss so frames captured in an earlier generation are always
 *   dropped—even across a background -> resume cycle while a frame is mid-parse.
 * - Tracks main-thread delivery eligibility via [activeDeliveryGeneration] / [tryConsumeDelivery]
 *   so queued UI callbacks are discarded if backgrounded or dismissed before execution.
 * - Deduplicates repeated invalid-QR notices within [invalidDedupWindowMs].
 * - Never exposes raw QR content in outcomes or [toString].
 */
class QrScanSessionController(
    private val decoder: QrCodeDecoder = QrCodeDecoder(),
    private val parser: (String) -> P2pPairingInput = ::parseP2pPairingInput,
    private val onValidInput: (P2pPairingInput) -> Unit,
    private val onUnbindCamera: (generation: Long) -> Unit,
    private val clockMs: () -> Long = { System.nanoTime() / 1_000_000L },
    private val invalidDedupWindowMs: Long = 2_000L,
) {
    private enum class Mode {
        Active,
        Paused,
        Completed,
    }

    private data class SessionState(
        val mode: Mode,
        val generation: Long,
        val deliverable: Boolean = false,
    )

    private val state = AtomicReference(SessionState(Mode.Active, generation = 1L, deliverable = false))
    private val feedbackLock = Any()
    private var lastInvalidKey: String? = null
    private var lastInvalidAtMs: Long = Long.MIN_VALUE

    val isCompleted: Boolean get() = state.get().mode == Mode.Completed
    val isStopped: Boolean get() = state.get().mode != Mode.Active
    val currentGeneration: Long get() = state.get().generation

    /** Returns the active scan generation if scanning is currently active, or `null` otherwise. */
    fun activeGeneration(): Long? = state.get().takeIf { it.mode == Mode.Active }?.generation

    /** True only while scanning remains active on the exact [generation]. */
    fun isGenerationActive(generation: Long): Boolean {
        val cur = state.get()
        return cur.mode == Mode.Active && cur.generation == generation
    }

    /**
     * True only while the session remains stopped on the exact [generation] that requested
     * camera teardown, so a delayed unbind from generation N can never detach a camera from
     * generation N+1 (even if generation N+1 has since stopped).
     */
    fun isUnbindGenerationCurrent(generation: Long): Boolean {
        val cur = state.get()
        return cur.mode != Mode.Active && cur.generation == generation
    }

    /**
     * Returns the generation token of an accepted valid scan that has not yet been delivered or
     * invalidated by background/stop/dismiss, or `null` otherwise.
     */
    fun activeDeliveryGeneration(): Long? =
        state.get().takeIf { it.mode == Mode.Completed && it.deliverable }?.generation

    /**
     * Atomically claims the one-shot UI delivery right for [generation]. Returns `false` if the
     * session was backgrounded, stopped, dismissed, or already delivered before the main thread ran.
     */
    fun tryConsumeDelivery(generation: Long): Boolean {
        while (true) {
            val cur = state.get()
            if (cur.mode != Mode.Completed || cur.generation != generation || !cur.deliverable) {
                return false
            }
            val consumed = cur.copy(deliverable = false)
            if (state.compareAndSet(cur, consumed)) {
                return true
            }
        }
    }

    /**
     * Analyzes one camera [QrLuminanceFrame] on the analyzer thread.
     *
     * When [expectedGeneration] is provided (captured once per frame before pixel extraction),
     * drops the frame immediately if the active scan generation has already changed. Also verifies
     * that the exact same [SessionState] still holds after decoding and atomically via CAS before
     * latching completion.
     */
    fun processFrame(
        frame: QrLuminanceFrame,
        expectedGeneration: Long? = null,
    ): QrScanFrameOutcome {
        val start = state.get()
        if (start.mode != Mode.Active) return QrScanFrameOutcome.Dropped
        if (expectedGeneration != null && start.generation != expectedGeneration) {
            return QrScanFrameOutcome.Dropped
        }
        val decoded = decoder.decodeCameraFrame(frame)
        if (state.get() != start) return QrScanFrameOutcome.Dropped
        return when (decoded) {
            QrDecodeResult.NotFound -> QrScanFrameOutcome.NoCode
            is QrDecodeResult.Found -> handleDecodedText(decoded.text, start)
        }
    }

    private fun handleDecodedText(rawText: String, start: SessionState): QrScanFrameOutcome {
        if (state.get() != start) return QrScanFrameOutcome.Dropped
        val parsed = try {
            parser(rawText)
        } catch (_: P2pPairingInputException.NotHermes) {
            return emitInvalid(start, "not_hermes") { QrScanFrameOutcome.NotHermes }
        } catch (e: P2pPairingInputException) {
            val msg = formatUserError(e)
            return emitInvalid(start, "err:$msg") { QrScanFrameOutcome.InvalidPairing(msg) }
        } catch (_: Throwable) {
            return emitInvalid(start, "err:fallback") { QrScanFrameOutcome.InvalidFallback }
        }

        val completedState = SessionState(
            mode = Mode.Completed,
            generation = start.generation + 1L,
            deliverable = true,
        )
        if (!state.compareAndSet(start, completedState)) {
            runCatching { parsed.secret.destroy() }
            return QrScanFrameOutcome.Dropped
        }
        if (state.get().generation == completedState.generation) {
            onUnbindCamera(completedState.generation)
        }
        if (state.get() != completedState) {
            runCatching { parsed.secret.destroy() }
            return QrScanFrameOutcome.Dropped
        }
        onValidInput(parsed)
        return QrScanFrameOutcome.Valid(parsed)
    }

    private inline fun emitInvalid(
        start: SessionState,
        key: String,
        create: () -> QrScanFrameOutcome,
    ): QrScanFrameOutcome {
        if (state.get() != start) return QrScanFrameOutcome.Dropped
        val now = clockMs()
        synchronized(feedbackLock) {
            if (state.get() != start) return QrScanFrameOutcome.Dropped
            if (lastInvalidKey == key && now - lastInvalidAtMs < invalidDedupWindowMs) {
                return QrScanFrameOutcome.DuplicateInvalidSuppressed
            }
            lastInvalidKey = key
            lastInvalidAtMs = now
        }
        return create()
    }

    /**
     * Stops frame processing, invalidates the current generation (dropping any in-flight or queued
     * result), and unbinds the camera when transitioning out of active scanning (`ON_PAUSE` / `ON_STOP`).
     *
     * If a valid scan was latched on the analyzer thread but not yet delivered to the UI
     * (`Mode.Completed` with `deliverable == true`), invalidates that pending delivery and
     * transitions to `Mode.Paused` so `ON_RESUME` rebinds and restarts analysis instead of leaving
     * the viewfinder stranded on black. Already-delivered or dismissed sessions stay `Mode.Completed`.
     */
    fun onBackground() {
        while (true) {
            val cur = state.get()
            val next = when {
                cur.mode == Mode.Completed && !cur.deliverable -> SessionState(
                    mode = Mode.Completed,
                    generation = cur.generation + 1L,
                    deliverable = false,
                )
                else -> SessionState(
                    mode = Mode.Paused,
                    generation = cur.generation + 1L,
                    deliverable = false,
                )
            }
            if (state.compareAndSet(cur, next)) {
                if (cur.mode == Mode.Active || (cur.mode == Mode.Completed && cur.deliverable)) {
                    onUnbindCamera(next.generation)
                }
                return
            }
        }
    }

    /** Re-enables scanning on a fresh generation on `ON_RESUME` only if not completed/dismissed. */
    fun onForegroundResume(): Boolean {
        while (true) {
            val cur = state.get()
            when (cur.mode) {
                Mode.Completed -> return false
                Mode.Active -> return true
                Mode.Paused -> {
                    val next = SessionState(
                        mode = Mode.Active,
                        generation = cur.generation + 1L,
                        deliverable = false,
                    )
                    if (state.compareAndSet(cur, next)) {
                        synchronized(feedbackLock) {
                            lastInvalidKey = null
                        }
                        return true
                    }
                }
            }
        }
    }

    /** Permanently stops frame processing, invalidates delivery, and unbinds the camera on dismiss. */
    fun onDismiss() {
        while (true) {
            val cur = state.get()
            val next = SessionState(
                mode = Mode.Completed,
                generation = cur.generation + 1L,
                deliverable = false,
            )
            if (state.compareAndSet(cur, next)) {
                if (cur.mode != Mode.Completed || cur.deliverable) {
                    onUnbindCamera(next.generation)
                }
                return
            }
        }
    }

    override fun toString(): String {
        val cur = state.get()
        return "QrScanSessionController(mode=${cur.mode}, generation=${cur.generation})"
    }
}
