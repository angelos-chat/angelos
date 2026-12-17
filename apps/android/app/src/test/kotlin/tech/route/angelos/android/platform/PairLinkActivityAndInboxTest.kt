package tech.route.angelos.android.platform

import android.content.ClipData
import android.content.ComponentName
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Looper
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.PairLinkActivity
import tech.route.angelos.android.core.parseP2pPairLink
import tech.route.angelos.android.model.P2pPairingInboxItem
import java.io.File
import java.time.Duration
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowLog
import org.robolectric.shadows.ShadowSystemClock

/**
 * Robolectric verification of the `PairLinkActivity` trampoline -> in-memory `P2pPairingInbox` ->
 * secret-free `MainActivity` handoff, manifest attributes, history guard, lifecycle isolation, and
 * log redaction (D3 / D8 / D11).
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class PairLinkActivityAndInboxTest {
    private val app: HermesApplication
        get() = ApplicationProvider.getApplicationContext()

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    private fun fixtureLink(name: String): String {
        val candidates = listOf(
            File("../../../core/tests/fixtures/qr/$name.link.txt").canonicalFile,
            File("core/tests/fixtures/qr/$name.link.txt").canonicalFile,
        )
        val file = candidates.firstOrNull { it.isFile }
            ?: error("Could not locate QR link fixture $name")
        return file.readText().trim()
    }

    private fun payloadBody(link: String): String =
        link.substringAfter("hermes-p2p-v1:").substringBeforeLast('.')

    @Before
    fun resetState() {
        app.pairingInbox.clear()
        ShadowLog.clear()
    }

    @Test
    fun manifestDeclaresExportedNoHistoryNoRecentsTrampolineForHermesP2pPair() {
        val pm = app.packageManager
        val component = ComponentName(app, PairLinkActivity::class.java)
        val info = pm.getActivityInfo(component, PackageManager.MATCH_DEFAULT_ONLY)

        assertTrue("PairLinkActivity must be exported", info.exported)
        assertEquals("PairLinkActivity must have empty taskAffinity", "", info.taskAffinity.orEmpty())
        assertTrue(
            "PairLinkActivity must declare noHistory",
            info.flags and ActivityInfo.FLAG_NO_HISTORY != 0,
        )
        assertTrue(
            "PairLinkActivity must declare excludeFromRecents",
            info.flags and ActivityInfo.FLAG_EXCLUDE_FROM_RECENTS != 0,
        )
        assertTrue(
            "PairLinkActivity must declare autoRemoveFromRecents",
            info.flags and ActivityInfo.FLAG_AUTO_REMOVE_FROM_RECENTS != 0,
        )

        val viewIntent = Intent(Intent.ACTION_VIEW, Uri.parse("hermes-p2p://pair?code=test"))
        val resolved = pm.resolveActivity(viewIntent, PackageManager.MATCH_DEFAULT_ONLY)
        assertNotNull("hermes-p2p://pair must resolve", resolved)
        assertEquals(PairLinkActivity::class.java.name, resolved!!.activityInfo.name)
        val pairMatches = pm.queryIntentActivities(viewIntent, PackageManager.MATCH_DEFAULT_ONLY)
        assertEquals(
            "PairLinkActivity must be the only exported hermes-p2p handler",
            listOf(PairLinkActivity::class.java.name),
            pairMatches.map { it.activityInfo.name },
        )

        // Unknown hosts also reach PairLinkActivity so core's parse_p2p_pair_link surfaces
        // unsupported_link ("Update Angelos") per D1/D2.
        val otherHost = Intent(Intent.ACTION_VIEW, Uri.parse("hermes-p2p://v2pair?code=test"))
        val resolvedOther = pm.resolveActivity(otherHost, PackageManager.MATCH_DEFAULT_ONLY)
        assertNotNull("hermes-p2p://v2pair must resolve to PairLinkActivity", resolvedOther)
        assertEquals(PairLinkActivity::class.java.name, resolvedOther!!.activityInfo.name)
        val otherMatches = pm.queryIntentActivities(otherHost, PackageManager.MATCH_DEFAULT_ONLY)
        assertEquals(
            listOf(PairLinkActivity::class.java.name),
            otherMatches.map { it.activityInfo.name },
        )
    }

    @Test
    fun trampolineRoutesUnknownHostToUnsupportedLinkUpdateAngelos() {
        val link = fixtureLink("minimal")
        val rawCode = link.substringAfter("code=")
        val secretBody = payloadBody(link)
        val unknownHostLink = "hermes-p2p://v2pair?code=$rawCode"

        val activity = Robolectric.buildActivity(
            PairLinkActivity::class.java,
            Intent(Intent.ACTION_VIEW, Uri.parse(unknownHostLink)),
        ).create().get()

        assertTrue("PairLinkActivity must finish immediately", activity.isFinishing)
        val started = shadowOf(activity).nextStartedActivity
        assertNotNull(started)
        assertEquals(MainActivity::class.java.name, started.component?.className)
        assertNull(started.data)
        assertTrue(started.extras == null || started.extras!!.isEmpty)

        val item = app.pairingInbox.consume() as P2pPairingInboxItem.Invalid
        assertTrue(
            "Unknown host must surface Update Angelos message, got: ${item.message}",
            "update angelos" in item.message.lowercase(),
        )
        assertFalse("error must never echo secret", secretBody in item.message)
    }

    @Test
    fun applicationPairingInboxUsesElapsedRealtimeClockForExpiry() {
        val link = fixtureLink("minimal")
        app.pairingInbox.submitExternalLink(link)
        assertTrue(app.pairingInbox.hasUnexpiredPending())

        // Advancing SystemClock.elapsedRealtime by 9m59s keeps the handoff valid.
        ShadowSystemClock.advanceBy(Duration.ofMinutes(9).plusSeconds(59))
        assertTrue(app.pairingInbox.hasUnexpiredPending())

        // Crossing 10m expires the inbox slot even without wall-clock or nanoTime progress.
        ShadowSystemClock.advanceBy(Duration.ofSeconds(1))
        assertFalse(app.pairingInbox.hasUnexpiredPending())
        assertNull(app.pairingInbox.consume())
    }

    @Test
    fun trampolineParsesIntoInboxLaunchesSecretFreeMainActivityAndFinishesInOnCreate() {
        val link = fixtureLink("bootstrap")
        val secretBody = payloadBody(link)
        val uri = Uri.parse(link)
        // Verify Android Uri.parse round-trip keeps the link byte-identical.
        assertEquals(link, uri.toString())

        val incoming = Intent(Intent.ACTION_VIEW, uri).apply {
            putExtra("untrusted_extra", secretBody)
            clipData = ClipData.newPlainText("untrusted", link)
        }
        val controller = Robolectric.buildActivity(PairLinkActivity::class.java, incoming).create()
        val activity = controller.get()

        assertTrue("PairLinkActivity must finish immediately in onCreate()", activity.isFinishing)

        val started = shadowOf(activity).nextStartedActivity
        assertNotNull("PairLinkActivity must start MainActivity", started)
        assertEquals(MainActivity::class.java.name, started.component?.className)
        assertEquals(PairLinkActivity.ACTION_OPEN_PAIRING_INBOX, started.action)
        assertTrue(started.flags and Intent.FLAG_ACTIVITY_NEW_TASK != 0)
        assertTrue(started.flags and Intent.FLAG_ACTIVITY_CLEAR_TOP != 0)
        assertTrue(started.flags and Intent.FLAG_ACTIVITY_SINGLE_TOP != 0)

        // Strictly zero secret, URI, extras, or clipData on the onward MainActivity intent!
        assertNull("MainActivity intent must have no data URI", started.data)
        assertNull("MainActivity intent must have no dataString", started.dataString)
        assertNull("MainActivity intent must have no clipData", started.clipData)
        assertTrue(
            "MainActivity intent must carry no extras",
            started.extras == null || started.extras!!.isEmpty,
        )
        assertFalse(secretBody in started.toString())
        assertFalse(link in started.toString())
        assertFalse(secretBody in started.toUri(0))
        assertFalse("hermes-p2p://" in started.toUri(0))

        // Inbox holds the parsed input once and clears immediately on consume.
        val token = app.pairingInbox.pendingToken.value
        assertNotNull("inbox must have a pending token", token)
        val item = app.pairingInbox.consume(token)
        assertTrue(item is P2pPairingInboxItem.Valid)
        val parsed = (item as P2pPairingInboxItem.Valid).input
        assertTrue(parsed.fromLink)
        assertEquals(parseP2pPairLink(link).preview, parsed.preview)
        assertNull("inbox must be cleared after single consume", app.pairingInbox.consume())

        // Zero secret leakage in toString() or logcat (ShadowLog).
        assertFalse(secretBody in item.toString())
        assertFalse(secretBody in parsed.toString())
        assertFalse(secretBody in app.pairingInbox.toString())
        for (log in ShadowLog.getLogs()) {
            val line = "${log.tag}: ${log.msg} ${log.throwable}"
            assertFalse("Secret leaked into logcat: $line", secretBody in line)
            assertFalse("Raw link leaked into logcat: $line", link in line)
        }
    }

    @Test
    fun trampolineIgnoresHistoryLaunchAndNonViewIntentsAndRoutesInvalidLinksSafely() {
        val link = fixtureLink("minimal")
        val secretBody = payloadBody(link)

        // 1. Launched from history -> ignored, finishes, no inbox entry, no MainActivity launch.
        val fromHistory = Intent(Intent.ACTION_VIEW, Uri.parse(link)).apply {
            addFlags(Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY)
        }
        val historyActivity = Robolectric.buildActivity(PairLinkActivity::class.java, fromHistory).create().get()
        assertTrue(historyActivity.isFinishing)
        assertNull(shadowOf(historyActivity).nextStartedActivity)
        assertNull(app.pairingInbox.pendingToken.value)

        // 2. Non-VIEW intent or missing data -> ignored.
        val noData = Robolectric.buildActivity(PairLinkActivity::class.java, Intent(Intent.ACTION_MAIN)).create().get()
        assertTrue(noData.isFinishing)
        assertNull(shadowOf(noData).nextStartedActivity)
        assertNull(app.pairingInbox.pendingToken.value)

        // 3. Invalid external link (fragment / malformed) -> fixed error in inbox + secret-free MainActivity intent.
        val badLink = "$link#fragment-should-fail"
        val badActivity = Robolectric.buildActivity(
            PairLinkActivity::class.java,
            Intent(Intent.ACTION_VIEW, Uri.parse(badLink)),
        ).create().get()
        assertTrue(badActivity.isFinishing)
        val next = shadowOf(badActivity).nextStartedActivity
        assertNotNull(next)
        assertNull(next.data)
        assertTrue(next.extras == null || next.extras!!.isEmpty)
        val errItem = app.pairingInbox.consume() as P2pPairingInboxItem.Invalid
        assertTrue(errItem.message.isNotBlank())
        assertFalse("error must never echo secret", secretBody in errItem.message)
        assertFalse("error must never echo fragment", "fragment-should-fail" in errItem.message)
    }

    @Test
    fun trampolineDoesNotJitterProcessForegroundStateInHermesApplication() {
        val model = runBlocking { app.appModel.await() }.also { idle() }
        ActivityScenario.launch(MainActivity::class.java).use { mainScenario ->
            idle()
            assertTrue(model.isAppActive)

            // Background MainActivity -> app transitions to background.
            mainScenario.moveToState(Lifecycle.State.CREATED)
            idle()
            assertFalse("app should be backgrounded when MainActivity stops", model.isAppActive)

            // Drive full PairLinkActivity lifecycle callbacks -> HermesApplication must ignore it!
            val trampoline = Robolectric.buildActivity(
                PairLinkActivity::class.java,
                Intent(Intent.ACTION_VIEW, Uri.parse(fixtureLink("minimal"))),
            ).create().start().stop().destroy()
            idle()
            assertFalse(
                "PairLinkActivity start/stop must NOT toggle AppModel foreground state",
                model.isAppActive,
            )
            assertNotNull(trampoline.get())
        }
    }
}
