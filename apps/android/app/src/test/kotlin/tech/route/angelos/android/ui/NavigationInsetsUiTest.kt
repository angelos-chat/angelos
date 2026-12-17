package tech.route.angelos.android.ui

import android.view.View
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Home
import androidx.compose.material.icons.filled.Settings
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.designsystem.AppNavigationSuite
import tech.route.angelos.android.designsystem.DestinationScaffold
import tech.route.angelos.android.designsystem.NavigationDestination
import tech.route.angelos.android.designsystem.AngelosTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * A screen inside the navigation bar ends where the bar begins: the bar already keeps clear of
 * the system navigation bar, so the screen's own scaffold must not leave that room again (a dark
 * band the height of the gesture bar, twice that with three-button navigation).
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h740dp")
class NavigationInsetsUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @Test
    fun aScreenInTheBottomBarEndsWhereTheBarBegins() {
        lateinit var view: View
        compose.runOnUiThread {
            view = ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        AppNavigationSuite(
                            destinations = listOf(
                                NavigationDestination("chats", "Chats", Icons.Filled.Home),
                                NavigationDestination("settings", "Settings", Icons.Filled.Settings),
                            ),
                            selected = "chats",
                            onSelect = {},
                        ) {
                            DestinationScaffold(title = "Chats") { padding ->
                                Box(Modifier.fillMaxSize().padding(padding).testTag("screen-content"))
                            }
                        }
                    }
                }
            }
            compose.activity.setContentView(view)
        }
        compose.waitForIdle()
        compose.runOnUiThread {
            val insets = WindowInsetsCompat.Builder()
                .setInsets(WindowInsetsCompat.Type.navigationBars(), Insets.of(0, 0, 0, 48))
                .setInsets(WindowInsetsCompat.Type.statusBars(), Insets.of(0, 24, 0, 0))
                .build()
            ViewCompat.dispatchApplyWindowInsets(view, insets)
        }
        compose.waitForIdle()
        val content = compose.onNodeWithTag("screen-content").getBoundsInRoot()
        // A bar item fills the bar's height: its top is the bar's top.
        val item = compose.onNode(hasText("Settings") and isSelectable()).getBoundsInRoot()
        assertEquals("the screen ends where the bar begins ($content, bar item $item)", item.top.value, content.bottom.value, 0.5f)
        // And the bar itself still keeps clear of the system navigation bar.
        assertEquals(740f - 48f, item.bottom.value, 0.5f)
    }
}
