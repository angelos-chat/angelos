package tech.route.angelos.android.platform

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.platform.LocalContext
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.model.PermissionOnboardingRecord
import tech.route.angelos.android.model.PermissionOnboardingRules
import tech.route.angelos.android.model.PermissionStatus
import tech.route.angelos.android.model.PermissionStep

/**
 * The runtime permissions the onboarding and Settings ▸ Permissions show (PLAN item 11): local
 * network (`ACCESS_LOCAL_NETWORK`, Android 17+), notifications (`POST_NOTIFICATIONS`) and the
 * camera (QR pairing, on a device that has one).
 */
class AndroidAppPermissions(
    private val context: Context,
    /** `ACCESS_LOCAL_NETWORK` exists from API 37; tests on an older Robolectric SDK say it does. */
    private val localNetworkApplicable: Boolean = Build.VERSION.SDK_INT >= 37,
) {
    fun permissionName(step: PermissionStep): String = when (step) {
        PermissionStep.LocalNetwork -> LOCAL_NETWORK_PERMISSION_NAME
        PermissionStep.Notifications -> Manifest.permission.POST_NOTIFICATIONS
        PermissionStep.Camera -> Manifest.permission.CAMERA
    }

    fun isApplicable(step: PermissionStep): Boolean = when (step) {
        PermissionStep.LocalNetwork -> localNetworkApplicable
        // `POST_NOTIFICATIONS` is API 33+, below the app's minSdk (35).
        PermissionStep.Notifications -> true
        PermissionStep.Camera -> hasCameraHardware(context)
    }

    fun isGranted(step: PermissionStep): Boolean =
        ContextCompat.checkSelfPermission(context, permissionName(step)) == PackageManager.PERMISSION_GRANTED

    fun shouldShowRationale(step: PermissionStep): Boolean {
        val activity = context.findHostActivity() ?: return false
        return ActivityCompat.shouldShowRequestPermissionRationale(activity, permissionName(step))
    }

    fun status(step: PermissionStep, record: PermissionOnboardingRecord): PermissionStatus =
        PermissionOnboardingRules.status(
            applicable = isApplicable(step),
            granted = isApplicable(step) && isGranted(step),
            requested = step in record.requested,
            showRationale = isApplicable(step) && shouldShowRationale(step),
        )

    fun statuses(record: PermissionOnboardingRecord): Map<PermissionStep, PermissionStatus> =
        PermissionStep.entries.associateWith { status(it, record) }
}

/** Overrides the device's [AndroidAppPermissions] (tests). */
val LocalAppPermissions = staticCompositionLocalOf<AndroidAppPermissions?> { null }

@Composable
fun rememberAppPermissions(): AndroidAppPermissions {
    LocalAppPermissions.current?.let { return it }
    val context = LocalContext.current
    return remember(context) { AndroidAppPermissions(context) }
}

/**
 * Tells the notification deliverer the system was asked outside its own lazy flow, so a refusal is
 * not asked again at the first notification.
 */
fun Context.notificationPermissionAsked(granted: Boolean) {
    (applicationContext as? HermesApplication)?.notifications?.onPermissionAskedElsewhere(granted)
}
