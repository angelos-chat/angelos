package tech.route.angelos.android.platform

import android.app.Application
import android.content.Context
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.model.PermissionOnboardingRecord
import tech.route.angelos.android.model.PermissionStep
import tech.route.angelos.android.model.ThemeMode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The device-local choices kept in the app-private preferences file. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class AndroidPreferencesTest {
    private val context: Application
        get() = ApplicationProvider.getApplicationContext()

    @Test
    fun hidingNousModelsIsOffUntilChosenAndSurvivesAnotherLaunch() {
        val first = AndroidPreferences(context)
        assertFalse("opt-in: nothing is hidden by default", first.hideNousModels.value)

        first.setHideNousModels(true)
        assertTrue(first.hideNousModels.value)

        // A new process reads the file again; a new instance stands for it.
        val relaunched = AndroidPreferences(context)
        assertTrue("the choice is stored on the device", relaunched.hideNousModels.value)

        relaunched.setHideNousModels(false)
        assertFalse(AndroidPreferences(context).hideNousModels.value)
    }

    @Test
    fun wallpaperColoursAreOffUntilChosenAndAStoredChoiceStays() {
        assertFalse("the brand palette is the default", AndroidPreferences(context).useDynamicColor.value)

        // An install that stored the old default (on) keeps it: only a missing key reads as off.
        context.getSharedPreferences("talarim_preferences", Context.MODE_PRIVATE).edit()
            .putBoolean("use_dynamic_color", true).commit()
        assertTrue(AndroidPreferences(context).useDynamicColor.value)

        AndroidPreferences(context).setUseDynamicColor(false)
        assertFalse(AndroidPreferences(context).useDynamicColor.value)
    }

    @Test
    fun hidingNousModelsLeavesTheOtherChoicesAlone() {
        val preferences = AndroidPreferences(context)
        preferences.setThemeMode(ThemeMode.Dark)
        preferences.setDefaultOperatorName("Ana")
        preferences.setBotRelayEnabled(true)

        preferences.setHideNousModels(true)

        val relaunched = AndroidPreferences(context)
        assertEquals(ThemeMode.Dark, relaunched.themeMode.value)
        assertEquals("Ana", relaunched.defaultOperatorName.value)
        assertTrue(relaunched.botRelayEnabled())
        assertTrue(relaunched.hideNousModels.value)
    }

    @Test
    fun permissionOnboardingProgressSurvivesAnotherLaunch() {
        assertEquals(PermissionOnboardingRecord(), AndroidPreferences(context).permissionOnboarding())
        val record = PermissionOnboardingRecord(
            completed = false,
            handled = setOf(PermissionStep.LocalNetwork),
            requested = setOf(PermissionStep.LocalNetwork, PermissionStep.Notifications),
        )
        AndroidPreferences(context).setPermissionOnboarding(record)
        assertEquals(record, AndroidPreferences(context).permissionOnboarding())

        AndroidPreferences(context).setPermissionOnboarding(record.copy(completed = true))
        assertTrue(AndroidPreferences(context).permissionOnboarding().completed)
    }
}
