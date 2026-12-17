package tech.route.angelos.android.platform

import android.os.Looper
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.BotScreenActivity
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.BotScreenKey
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Verifies process-wide started-activity counting in [HermesApplication] (Item 8):
 * opening [BotScreenActivity] in its own document task and stopping [MainActivity] keeps the app
 * active (never suspending P2P) until EVERY started activity stops.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class P2pLifecycleActivityTest {
    private val app: HermesApplication
        get() = ApplicationProvider.getApplicationContext()

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    private fun model(): AppModel = runBlocking { app.appModel.await() }.also { idle() }

    @Test
    fun stoppingMainActivityWhileBotScreenActivityIsStartedKeepsAppActive() {
        val model = model()
        ActivityScenario.launch(MainActivity::class.java).use { mainScenario ->
            idle()
            assertTrue("MainActivity started -> app must be active", model.isAppActive)

            val screenIntent = BotScreenActivity.intent(app, BotScreenKey("gw-p2p", "default"))
            ActivityScenario.launch<BotScreenActivity>(screenIntent).use { screenScenario ->
                idle()
                assertTrue("Both activities started -> app must remain active", model.isAppActive)

                // Move MainActivity to background (STOPPED) while BotScreenActivity stays on screen.
                mainScenario.moveToState(Lifecycle.State.CREATED)
                idle()
                assertTrue(
                    "MainActivity stopped while BotScreenActivity is visible must NOT background app or suspend P2P",
                    model.isAppActive,
                )

                // Now stop BotScreenActivity too -> zero started activities -> app backgrounds.
                screenScenario.moveToState(Lifecycle.State.CREATED)
                idle()
                assertFalse(
                    "All activities stopped -> app must transition to background",
                    model.isAppActive,
                )
            }
        }
    }

    @Test
    fun coldHeadlessNonRobolectricStartDefaultsToBackgroundUntilActivityStarts() {
        assertFalse(
            "real Android cold headless process launch (0 started activities) must start backgrounded",
            HermesApplication.computeInitiallyActive(isRobolectric = false, startedCount = 0),
        )
        assertTrue(
            "real Android launch with >= 1 started activity must start active",
            HermesApplication.computeInitiallyActive(isRobolectric = false, startedCount = 1),
        )
    }
}
