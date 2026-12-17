package tech.route.angelos.android.platform

import tech.route.angelos.android.core.P2pPairingInput
import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import javax.imageio.ImageIO
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Pure-JVM tests for [QrScanSessionController]: verifies camera unbinding on valid code, on
 * dismiss, and on background, strict dropping of late/in-flight frames, and invalid-QR dedup (D3/D8).
 */
class QrScannerSessionTest {
    private fun loadFixtureFrame(name: String): Pair<QrLuminanceFrame, String> {
        val dir = listOf(
            File("../../../core/tests/fixtures/qr").canonicalFile,
            File("core/tests/fixtures/qr").canonicalFile,
        ).firstOrNull { it.isDirectory }
            ?: error("Could not locate core/tests/fixtures/qr")
        val img = ImageIO.read(File(dir, "$name.png"))
        val argb = IntArray(img.width * img.height)
        img.getRGB(0, 0, img.width, img.height, argb, 0, img.width)
        val link = File(dir, "$name.link.txt").readText().trim()
        return QrCodeDecoder.argbToLuminanceFrame(argb, img.width, img.height) to link
    }

    private fun qrFrameForText(text: String): QrLuminanceFrame {
        val matrix = QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, 256, 256)
        val argb = IntArray(256 * 256) { idx ->
            if (matrix.get(idx % 256, idx / 256)) 0xFF000000.toInt() else 0xFFFFFFFF.toInt()
        }
        return QrCodeDecoder.argbToLuminanceFrame(argb, 256, 256)
    }

    @Test
    fun unbindsImmediatelyOnValidCodeAndDropsAllLateFrames() {
        val (frameA, linkA) = loadFixtureFrame("minimal")
        val (frameB, _) = loadFixtureFrame("bootstrap")
        val payloadA = linkA.substringAfter("hermes-p2p-v1:").substringBeforeLast('.')

        val validCount = AtomicInteger(0)
        val unbindCount = AtomicInteger(0)
        val accepted = AtomicReference<P2pPairingInput?>(null)

        val controller = QrScanSessionController(
            onValidInput = {
                validCount.incrementAndGet()
                accepted.set(it)
            },
            onUnbindCamera = { unbindCount.incrementAndGet() },
        )

        val first = controller.processFrame(frameA)
        assertTrue(first is QrScanFrameOutcome.Valid)
        assertEquals(1, validCount.get())
        assertEquals(1, unbindCount.get())
        assertNotNull(accepted.get())
        assertTrue(controller.isCompleted)
        assertTrue(controller.isStopped)

        // Outcome toString must redact the secret.
        assertTrue("<redacted>" in first.toString())
        assertFalse(payloadA in first.toString())

        // Late frames (even with a different valid QR) MUST be dropped with zero extra callbacks.
        assertEquals(QrScanFrameOutcome.Dropped, controller.processFrame(frameB))
        assertEquals(QrScanFrameOutcome.Dropped, controller.processFrame(frameA))
        assertEquals(1, validCount.get())
        assertEquals(1, unbindCount.get())

        // Foreground resume after completion does NOT re-open the session.
        assertFalse(controller.onForegroundResume())
        assertEquals(QrScanFrameOutcome.Dropped, controller.processFrame(frameB))
    }

    @Test
    fun unbindsOnBackgroundDropsInFlightAndLateFramesAndResumesCleanly() {
        val (frame, _) = loadFixtureFrame("minimal")
        val validCount = AtomicInteger(0)
        val unbindCount = AtomicInteger(0)
        val inParser = CountDownLatch(1)
        val releaseParser = CountDownLatch(1)

        val controller = QrScanSessionController(
            parser = { raw ->
                inParser.countDown()
                assertTrue(releaseParser.await(5, TimeUnit.SECONDS))
                tech.route.angelos.android.core.parseP2pPairingInput(raw)
            },
            onValidInput = { validCount.incrementAndGet() },
            onUnbindCamera = { unbindCount.incrementAndGet() },
        )

        // Start analyzing a frame on a background thread; pause/background while parse is mid-flight!
        val outcomeRef = AtomicReference<QrScanFrameOutcome?>()
        val worker = Thread {
            outcomeRef.set(controller.processFrame(frame))
        }
        worker.start()
        assertTrue(inParser.await(5, TimeUnit.SECONDS))

        controller.onBackground()
        assertEquals(1, unbindCount.get())
        assertTrue(controller.isStopped)

        // Release mid-flight frame -> must be Dropped, NEVER delivered!
        releaseParser.countDown()
        worker.join(5_000)
        assertEquals(QrScanFrameOutcome.Dropped, outcomeRef.get())
        assertEquals(0, validCount.get())

        // Subsequent frame while backgrounded -> Dropped.
        assertEquals(QrScanFrameOutcome.Dropped, controller.processFrame(frame))
        assertEquals(0, validCount.get())

        // Returning to foreground resumes cleanly when no valid code completed the session.
        assertTrue(controller.onForegroundResume())
        assertFalse(controller.isStopped)
    }

    @Test
    fun unbindsOnDismissAndDropsFramesPermanently() {
        val (frame, _) = loadFixtureFrame("bootstrap")
        val validCount = AtomicInteger(0)
        val unbindCount = AtomicInteger(0)
        val received = AtomicReference<P2pPairingInput?>(null)

        val controller = QrScanSessionController(
            onValidInput = {
                validCount.incrementAndGet()
                received.set(it)
            },
            onUnbindCamera = { unbindCount.incrementAndGet() },
        )

        controller.onDismiss()
        assertEquals(1, unbindCount.get())
        assertEquals(QrScanFrameOutcome.Dropped, controller.processFrame(frame))
        assertNull(received.get())
        assertEquals(0, validCount.get())

        // Double dismiss does not double-unbind; resume cannot revive a dismissed session.
        controller.onDismiss()
        assertEquals(1, unbindCount.get())
        assertFalse(controller.onForegroundResume())
    }

    @Test
    fun deduplicatesRepeatedInvalidQrErrorsWithoutEchoingContent() {
        var nowMs = 1_000L
        val nonHermes = qrFrameForText("https://attacker.example/secret-token")
        val controller = QrScanSessionController(
            onValidInput = {},
            onUnbindCamera = {},
            clockMs = { nowMs },
            invalidDedupWindowMs = 2_000L,
        )

        val first = controller.processFrame(nonHermes)
        assertEquals(QrScanFrameOutcome.NotHermes, first)
        assertFalse("attacker.example" in first.toString())

        // Within dedup window -> suppressed.
        nowMs += 500L
        assertEquals(QrScanFrameOutcome.DuplicateInvalidSuppressed, controller.processFrame(nonHermes))

        // Past dedup window -> reported again.
        nowMs += 2_000L
        assertEquals(QrScanFrameOutcome.NotHermes, controller.processFrame(nonHermes))
    }

    @Test
    fun inFlightFrameSurvivingBackgroundAndResumeCycleIsDroppedByGeneration() {
        val (frameA, _) = loadFixtureFrame("minimal")
        val (frameB, _) = loadFixtureFrame("bootstrap")
        val validCount = AtomicInteger(0)
        val inParser = CountDownLatch(1)
        val releaseParser = CountDownLatch(1)
        val blockFirst = AtomicInteger(0)

        val controller = QrScanSessionController(
            parser = { raw ->
                if (blockFirst.incrementAndGet() == 1) {
                    inParser.countDown()
                    assertTrue(releaseParser.await(5, TimeUnit.SECONDS))
                }
                tech.route.angelos.android.core.parseP2pPairingInput(raw)
            },
            onValidInput = { validCount.incrementAndGet() },
            onUnbindCamera = {},
        )

        val genBefore = controller.currentGeneration
        val staleOutcome = AtomicReference<QrScanFrameOutcome?>()
        val worker = Thread { staleOutcome.set(controller.processFrame(frameA)) }
        worker.start()
        assertTrue(inParser.await(5, TimeUnit.SECONDS))

        // Background (ON_PAUSE + ON_STOP) and resume (ON_RESUME) while Frame A is still in parser!
        controller.onBackground()
        controller.onBackground()
        assertTrue(controller.onForegroundResume())
        assertTrue("generation must advance across background/resume", controller.currentGeneration > genBefore)

        // Release stale Frame A -> MUST be Dropped, never Valid!
        releaseParser.countDown()
        worker.join(5_000)
        assertEquals(QrScanFrameOutcome.Dropped, staleOutcome.get())
        assertEquals(0, validCount.get())
        assertFalse(controller.isCompleted)

        // A fresh Frame B captured after resume succeeds on the new generation.
        val fresh = controller.processFrame(frameB)
        assertTrue(fresh is QrScanFrameOutcome.Valid)
        assertEquals(1, validCount.get())
    }

    @Test
    fun deliveryTokenIsOneShotAndInvalidatedByDismissOrBackgroundBeforeMainThreadRuns() {
        val (frame, _) = loadFixtureFrame("minimal")

        // 1. Dismiss after scan completes invalidates queued main-thread delivery.
        val dismissController = QrScanSessionController(onValidInput = {}, onUnbindCamera = {})
        assertTrue(dismissController.processFrame(frame) is QrScanFrameOutcome.Valid)
        val token1 = dismissController.activeDeliveryGeneration()
        assertNotNull(token1)
        dismissController.onDismiss()
        assertNull(dismissController.activeDeliveryGeneration())
        assertFalse(dismissController.tryConsumeDelivery(token1!!))

        // 2. Background after scan completes also invalidates queued main-thread delivery.
        val bgController = QrScanSessionController(onValidInput = {}, onUnbindCamera = {})
        assertTrue(bgController.processFrame(frame) is QrScanFrameOutcome.Valid)
        val token2 = bgController.activeDeliveryGeneration()
        assertNotNull(token2)
        bgController.onBackground()
        assertNull(bgController.activeDeliveryGeneration())
        assertFalse(bgController.tryConsumeDelivery(token2!!))

        // 3. Normal delivery succeeds exactly once (one-shot).
        val okController = QrScanSessionController(onValidInput = {}, onUnbindCamera = {})
        assertTrue(okController.processFrame(frame) is QrScanFrameOutcome.Valid)
        val token3 = okController.activeDeliveryGeneration()
        assertNotNull(token3)
        assertTrue(okController.tryConsumeDelivery(token3!!))
        assertFalse(okController.tryConsumeDelivery(token3))
    }

    @Test
    fun unexpectedParserThrowableReturnsInvalidFallbackAndDeduplicates() {
        var nowMs = 1_000L
        val (frame, _) = loadFixtureFrame("minimal")
        val controller = QrScanSessionController(
            parser = { throw IllegalStateException("leaked-secret-value") },
            onValidInput = {},
            onUnbindCamera = {},
            clockMs = { nowMs },
            invalidDedupWindowMs = 2_000L,
        )

        val first = controller.processFrame(frame)
        assertEquals(QrScanFrameOutcome.InvalidFallback, first)
        assertFalse("leaked-secret-value" in first.toString())

        nowMs += 500L
        assertEquals(QrScanFrameOutcome.DuplicateInvalidSuppressed, controller.processFrame(frame))

        nowMs += 2_000L
        assertEquals(QrScanFrameOutcome.InvalidFallback, controller.processFrame(frame))
    }

    @Test
    fun processFrameDropsStaleExpectedGenerationAfterBackgroundResumeCycle() {
        val (frameA, _) = loadFixtureFrame("minimal")
        val (frameB, _) = loadFixtureFrame("bootstrap")
        val validCount = AtomicInteger(0)
        val controller = QrScanSessionController(
            onValidInput = { validCount.incrementAndGet() },
            onUnbindCamera = {},
        )

        val staleGen = requireNotNull(controller.activeGeneration())
        controller.onBackground()
        assertTrue(controller.onForegroundResume())
        val freshGen = requireNotNull(controller.activeGeneration())
        assertTrue("generation must advance across pause/resume", freshGen > staleGen)

        // Frame whose generation was captured before background/resume MUST be dropped immediately.
        assertEquals(QrScanFrameOutcome.Dropped, controller.processFrame(frameA, expectedGeneration = staleGen))
        assertEquals(0, validCount.get())
        assertFalse(controller.isCompleted)

        // Frame captured on the fresh generation succeeds.
        val fresh = controller.processFrame(frameB, expectedGeneration = freshGen)
        assertTrue(fresh is QrScanFrameOutcome.Valid)
        assertEquals(1, validCount.get())
        (fresh as QrScanFrameOutcome.Valid).input.secret.destroy()
    }

    @Test
    fun onBackgroundAfterUndeliveredValidScanAllowsResumeWhileDeliveredStaysCompleted() {
        val (frameA, _) = loadFixtureFrame("minimal")
        val (frameB, _) = loadFixtureFrame("bootstrap")

        // 1. Valid scan latched on analyzer thread, then ON_PAUSE drops undelivered delivery ->
        //    must transition to Paused so ON_RESUME restarts scanning.
        val undeliveredController = QrScanSessionController(onValidInput = {}, onUnbindCamera = {})
        val firstOutcome = undeliveredController.processFrame(frameA) as QrScanFrameOutcome.Valid
        val pendingToken = requireNotNull(undeliveredController.activeDeliveryGeneration())
        undeliveredController.onBackground()
        assertNull(undeliveredController.activeDeliveryGeneration())
        assertFalse(undeliveredController.tryConsumeDelivery(pendingToken))
        assertTrue("resume after undelivered scan dropped on pause must re-enable scanning", undeliveredController.onForegroundResume())
        assertFalse(undeliveredController.isStopped)
        assertFalse(undeliveredController.isCompleted)
        val resumedOutcome = undeliveredController.processFrame(frameB)
        assertTrue(resumedOutcome is QrScanFrameOutcome.Valid)
        firstOutcome.input.secret.destroy()
        (resumedOutcome as QrScanFrameOutcome.Valid).input.secret.destroy()

        // 2. Valid scan ALREADY delivered via tryConsumeDelivery -> onBackground must keep Completed.
        val deliveredController = QrScanSessionController(onValidInput = {}, onUnbindCamera = {})
        val deliveredOutcome = deliveredController.processFrame(frameA) as QrScanFrameOutcome.Valid
        val deliveredToken = requireNotNull(deliveredController.activeDeliveryGeneration())
        assertTrue(deliveredController.tryConsumeDelivery(deliveredToken))
        deliveredController.onBackground()
        assertFalse("resume after delivered scan must stay completed", deliveredController.onForegroundResume())
        assertEquals(QrScanFrameOutcome.Dropped, deliveredController.processFrame(frameB))
        deliveredOutcome.input.secret.destroy()
    }

    @Test
    fun unbindGenerationTokenRemainsValidOnlyForExactStoppedGeneration() {
        val (frameA, _) = loadFixtureFrame("minimal")
        val (frameB, _) = loadFixtureFrame("bootstrap")
        val unbindGenerations = mutableListOf<Long>()
        val controller = QrScanSessionController(
            onValidInput = {},
            onUnbindCamera = { gen -> unbindGenerations.add(gen) },
        )

        val initialActiveGen = requireNotNull(controller.activeGeneration())
        assertFalse("active generation must not be valid for teardown", controller.isUnbindGenerationCurrent(initialActiveGen))

        // 1. Valid completion emits generation token for the stopped completion state.
        val firstOutcome = controller.processFrame(frameA) as QrScanFrameOutcome.Valid
        assertEquals(1, unbindGenerations.size)
        val completionGen1 = unbindGenerations.last()
        assertTrue(controller.isUnbindGenerationCurrent(completionGen1))
        assertFalse(controller.isUnbindGenerationCurrent(initialActiveGen))

        // 2. Background before delivery invalidates completionGen1 and emits a fresh pause generation.
        controller.onBackground()
        assertEquals(2, unbindGenerations.size)
        val pauseGen = unbindGenerations.last()
        assertTrue(pauseGen > completionGen1)
        assertFalse("pause must invalidate earlier completion unbind token", controller.isUnbindGenerationCurrent(completionGen1))
        assertTrue(controller.isUnbindGenerationCurrent(pauseGen))

        // 3. Resume makes every prior unbind token invalid, and active generation is not stopped.
        assertTrue(controller.onForegroundResume())
        val resumedActiveGen = requireNotNull(controller.activeGeneration())
        assertFalse(controller.isUnbindGenerationCurrent(completionGen1))
        assertFalse(controller.isUnbindGenerationCurrent(pauseGen))
        assertFalse(controller.isUnbindGenerationCurrent(resumedActiveGen))

        // 4. Subsequent completion on resumed session has its own generation token; completionGen1 stays invalid.
        val secondOutcome = controller.processFrame(frameB) as QrScanFrameOutcome.Valid
        assertEquals(3, unbindGenerations.size)
        val completionGen2 = unbindGenerations.last()
        assertTrue(completionGen2 > resumedActiveGen)
        assertFalse("gen1 teardown token must stay invalid even when gen2 is stopped", controller.isUnbindGenerationCurrent(completionGen1))
        assertTrue(controller.isUnbindGenerationCurrent(completionGen2))

        // 5. Consuming delivery keeps completionGen2 valid (generation unchanged), while dismiss advances it.
        assertTrue(controller.tryConsumeDelivery(completionGen2))
        assertTrue(controller.isUnbindGenerationCurrent(completionGen2))
        controller.onDismiss()
        assertFalse(controller.isUnbindGenerationCurrent(completionGen2))
        assertEquals("dismiss after delivered completion does not double-unbind", 3, unbindGenerations.size)

        firstOutcome.input.secret.destroy()
        secondOutcome.input.secret.destroy()
    }
}
