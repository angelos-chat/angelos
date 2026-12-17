package tech.route.angelos.android.ui

import androidx.compose.ui.platform.ViewRootForTest
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.junit4.ComposeTestRule
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.ShadowViewRootImpl

/**
 * Waits for something the screen does not show (a model state, a gateway call, a file, the store).
 * Under Robolectric the test thread is the main thread, and `waitUntil` runs the main looper only
 * when its condition reads the compose tree; a condition that does not leaves every coroutine
 * resumed on Main after an IO or Default hop waiting until the timeout. So each poll idles first.
 */
internal fun ComposeTestRule.waitForModel(timeoutMillis: Long = 5_000, condition: () -> Boolean) =
    waitUntil(timeoutMillis) {
        waitForIdle()
        condition()
    }

/**
 * Gives the window holding [node] (a dialog, a sheet) window focus, as the system does on a device.
 * Robolectric never focuses a dialog's window, and since Compose 1.13 a window without it starts no
 * text input session and its buttons ignore clicks, so a test of either must focus it first.
 */
internal fun ComposeTestRule.focusWindowOf(node: SemanticsNodeInteraction) {
    val view = (node.fetchSemanticsNode().root as ViewRootForTest).view
    runOnUiThread { Shadow.extract<ShadowViewRootImpl>(view.rootView.parent).callWindowFocusChanged(true) }
    // Compose sees the focus on its next frame; with a paused clock nothing else would draw one.
    mainClock.advanceTimeByFrame()
    waitForIdle()
}
