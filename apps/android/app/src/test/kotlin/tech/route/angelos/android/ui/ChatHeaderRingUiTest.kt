package tech.route.angelos.android.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasProgressBarRangeInfo
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.designsystem.LocalReduceMotion
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.ConnectionState
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ChatHeaderRingUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private var busy by mutableStateOf(false)

    /** The owner face and its gap stay put throughout the turn. */
    private val shifted = 42.dp

    private fun show(busy: Boolean, reduce: Boolean = false) {
        this.busy = busy
        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            CompositionLocalProvider(LocalReduceMotion provides reduce) {
                                ChatHeaderTitle(
                                    title = "Router Wi-Fi audit",
                                    busy = this@ChatHeaderRingUiTest.busy,
                                    status = null,
                                    connection = ConnectionState.Connected,
                                    paused = false,
                                )
                            }
                        }
                    }
                },
            )
        }
    }

    private fun titleLeft(): Dp = compose.onNodeWithTag("destination-title").getUnclippedBoundsInRoot().left

    private fun assertTitleAt(expected: Dp, why: String) {
        val left = titleLeft()
        assertTrue("$why: the title is at $left, not $expected", (left - expected).value in -0.5f..0.5f)
    }

    /** A turn starts or ends, and the next frame composes it (the clock is paused). */
    private fun turn(running: Boolean) {
        compose.runOnUiThread {
            busy = running
            Snapshot.sendApplyNotifications()
        }
        compose.mainClock.advanceTimeByFrame()
    }

    private fun ring() = compose.onNodeWithTag("chat-header-ring")

    @After
    fun resumeTheClock() {
        compose.mainClock.autoAdvance = true
    }

    @Test
    fun ownerReplacesRingAndTitleNeverMoves() {
        for (reduce in listOf(false, true)) {
            show(busy = false, reduce = reduce)
            assertTitleAt(shifted, "idle")
            for (busy in listOf(true, false)) {
                turn(busy)
                compose.onNodeWithTag("chat-header-bot-mark").assertIsDisplayed()
                ring().assertDoesNotExist()
                assertTitleAt(shifted, "stable position")
            }
        }
    }
}
