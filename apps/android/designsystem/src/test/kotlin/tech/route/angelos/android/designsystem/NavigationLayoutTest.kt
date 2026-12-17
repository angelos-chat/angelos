package tech.route.angelos.android.designsystem

import androidx.window.core.layout.WindowSizeClass
import androidx.window.core.layout.computeWindowSizeClass
import org.junit.Assert.assertEquals
import org.junit.Test

/** ANDROID-PLAN §4.2: bottom bar under 600 dp, rail to 1199 dp, expanded rail from 1200 dp. */
class NavigationLayoutTest {
    private fun layoutAt(widthDp: Int) =
        NavigationLayout.of(WindowSizeClass.BREAKPOINTS_V2.computeWindowSizeClass(widthDp, 800))

    @Test
    fun theNavigationFollowsTheWindowWidthClass() {
        assertEquals(NavigationLayout.BottomBar, layoutAt(360))
        assertEquals(NavigationLayout.BottomBar, layoutAt(599))
        assertEquals(NavigationLayout.Rail, layoutAt(600))
        assertEquals(NavigationLayout.Rail, layoutAt(839))
        assertEquals(NavigationLayout.Rail, layoutAt(840))
        assertEquals(NavigationLayout.Rail, layoutAt(1199))
        assertEquals(NavigationLayout.ExpandedRail, layoutAt(1200))
        assertEquals(NavigationLayout.ExpandedRail, layoutAt(1600))
    }
}
