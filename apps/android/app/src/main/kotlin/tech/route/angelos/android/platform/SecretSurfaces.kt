package tech.route.angelos.android.platform

import android.app.Activity
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.net.Uri
import android.os.PersistableBundle
import android.view.View
import android.view.Window
import android.view.WindowManager
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.compose.ui.window.SecureFlagPolicy
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.model.ExternalBrowser
import java.util.WeakHashMap

/**
 * `FLAG_SECURE` for the windows that show secrets (ANDROID-PLAN §6.8: reveal under `FLAG_SECURE`).
 * Each secret field and secret pane holds the flag on the activity window while it is on screen;
 * dialogs that show secrets are `SecureOn` ([SecretDialog]). Holds are counted per window, so the
 * flag stays until the last one leaves, and a window that already had it keeps it.
 */
object SecureWindows {
    private class Hold(var count: Int, val hadFlag: Boolean)

    private val holds = WeakHashMap<Window, Hold>()

    fun acquire(window: Window) {
        val hold = holds.getOrPut(window) {
            Hold(0, window.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0)
        }
        if (hold.count++ == 0 && !hold.hadFlag) window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
    }

    fun release(window: Window) {
        val hold = holds[window] ?: return
        if (--hold.count > 0) return
        holds.remove(window)
        if (!hold.hadFlag) window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
    }

    fun isSecure(window: Window): Boolean = window.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0
}

/** Whether [this] view is drawn in a Compose dialog's window. */
fun View.isInDialog(): Boolean {
    var view: View? = this
    while (view != null) {
        if (view is DialogWindowProvider) return true
        view = view.parent as? View
    }
    return false
}

/** The activity window [this] view is drawn in. */
fun View.activityWindow(): Window? {
    var context: Context? = context
    while (context is ContextWrapper) {
        if (context is Activity) return context.window
        context = context.baseContext
    }
    return null
}

/**
 * Holds `FLAG_SECURE` on the activity window while this is in composition. Inside a dialog it
 * does nothing: Compose sets a dialog window's flag from its `securePolicy` and would undo a hold,
 * so every dialog that shows a secret is a [SecretDialog] or [SecretAlertDialog] (`SecureOn`).
 */
@Composable
fun SecureWindow() {
    val view = LocalView.current
    DisposableEffect(view) {
        val window = if (view.isInDialog()) null else view.activityWindow()
        window?.let(SecureWindows::acquire)
        onDispose { window?.let(SecureWindows::release) }
    }
}

/** The dialog properties of every window that shows a secret. */
fun secretDialogProperties(usePlatformDefaultWidth: Boolean = true, dismissOnClickOutside: Boolean = true) =
    DialogProperties(
        dismissOnClickOutside = dismissOnClickOutside,
        usePlatformDefaultWidth = usePlatformDefaultWidth,
        securePolicy = SecureFlagPolicy.SecureOn,
    )

/** A dialog that shows secrets: its window and the activity behind it are always `FLAG_SECURE`. */
@Composable
fun SecretDialog(onDismissRequest: () -> Unit, usePlatformDefaultWidth: Boolean = true, content: @Composable () -> Unit) {
    SecureWindow()
    AngelosDialog(onDismissRequest = onDismissRequest, properties = secretDialogProperties(usePlatformDefaultWidth), content = content)
}

/** An alert that shows secrets: its window and the activity behind it are always `FLAG_SECURE`. */
@Composable
fun SecretAlertDialog(
    onDismissRequest: () -> Unit,
    confirmButton: @Composable () -> Unit,
    dismissButton: @Composable (() -> Unit)? = null,
    title: @Composable (() -> Unit)? = null,
    text: @Composable (() -> Unit)? = null,
) {
    SecureWindow()
    AngelosAlertDialog(
        onDismissRequest = onDismissRequest,
        confirmButton = confirmButton,
        dismissButton = dismissButton,
        title = title,
        text = text,
        properties = secretDialogProperties(),
    )
}

/**
 * A clip of [text] marked sensitive, so the system's copy confirmation and the keyboard's
 * clipboard strip never show it (`ClipDescription.EXTRA_IS_SENSITIVE`, Android 13 and later; the
 * app's minimum is 15).
 */
fun sensitiveClip(label: String, text: String): ClipData =
    ClipData.newPlainText(label, text).apply {
        description.extras = PersistableBundle().apply { putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true) }
    }

fun copySensitiveToClipboard(context: Context, label: String, text: String) {
    context.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(sensitiveClip(label, text))
}

/** A plain (non-secret) copy, such as a CLI command or a device code. */
fun copyToClipboard(context: Context, label: String, text: String) {
    context.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText(label, text))
}

/**
 * Opens validated `http`/`https` links in a Custom Tab: the user's own browser, never a
 * `WebView` (Owner Decision 4). Without a Custom Tabs browser it falls back to the default one.
 *
 * Connector sign-in in Capabilities (A10) needs the same; once both phases land the two should
 * share this one.
 */
class CustomTabBrowser(private val context: Context) : ExternalBrowser {
    override fun open(url: String): Boolean {
        val uri = Uri.parse(url)
        if (uri.scheme != "https" && uri.scheme != "http") return false
        return try {
            val intent = CustomTabsIntent.Builder().setShowTitle(true).build()
            if (context !is Activity) intent.intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            intent.launchUrl(context, uri)
            true
        } catch (_: android.content.ActivityNotFoundException) {
            false
        }
    }
}
