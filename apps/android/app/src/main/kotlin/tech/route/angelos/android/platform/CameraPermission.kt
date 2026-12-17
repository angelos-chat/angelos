package tech.route.angelos.android.platform

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.PackageManager
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat

/**
 * Runtime camera hardware and permission helpers for the in-app QR scanner (D8).
 *
 * `uses-feature android.hardware.camera required="false"` keeps camera-less devices eligible, and
 * [hasCameraHardware] hides the Scan QR action on devices with no camera.
 */
fun hasCameraHardware(context: Context): Boolean =
    context.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)

fun hasCameraPermission(context: Context): Boolean =
    ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
        PackageManager.PERMISSION_GRANTED

fun shouldShowCameraPermissionRationale(context: Context): Boolean {
    val activity = context.findHostActivity() ?: return false
    return ActivityCompat.shouldShowRequestPermissionRationale(activity, Manifest.permission.CAMERA)
}

internal fun Context.findHostActivity(): Activity? {
    var current: Context? = this
    while (current is ContextWrapper) {
        if (current is Activity) return current
        current = current.baseContext
    }
    return null
}

/** UI state for camera permission denial messaging inside the P2P add-gateway form. */
enum class CameraPermissionBannerState {
    None,
    DeniedCanRetry,
    PermanentlyDenied,
}
