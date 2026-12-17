package tech.route.angelos.android.designsystem

import android.view.View
import android.view.Window
import android.view.WindowManager
import androidx.compose.material3.AlertDialog
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider

// Every dialog in the app dims what is behind it by the SCRIM token (spec §1: 22 % light, 43 %
// dark) instead of the platform's default. The dim follows the app's own light or dark (the
// theme's), not the system's: the user can force either.

/** The window of the Compose dialog [this] view is drawn in; none outside a dialog. */
private fun View.dialogWindow(): Window? {
    var view: View? = this
    while (view != null) {
        if (view is DialogWindowProvider) return view.window
        view = view.parent as? View
    }
    return null
}

/** Dims the dialog window this is drawn in by the SCRIM token's opacity. Draws nothing. */
@Composable
fun DialogScrim() {
    val view = LocalView.current
    val dim = AngelosTheme.colors.scrim.alpha
    SideEffect {
        val window = view.dialogWindow() ?: return@SideEffect
        window.addFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND)
        window.setDimAmount(dim)
    }
}

/** [Dialog], dimming behind it by the SCRIM token. */
@Composable
fun AngelosDialog(
    onDismissRequest: () -> Unit,
    properties: DialogProperties = DialogProperties(),
    content: @Composable () -> Unit,
) {
    Dialog(onDismissRequest = onDismissRequest, properties = properties) {
        DialogScrim()
        content()
    }
}

/** Material 3's [AlertDialog], dimming behind it by the SCRIM token. */
@Composable
fun AngelosAlertDialog(
    onDismissRequest: () -> Unit,
    confirmButton: @Composable () -> Unit,
    modifier: Modifier = Modifier,
    dismissButton: @Composable (() -> Unit)? = null,
    icon: @Composable (() -> Unit)? = null,
    title: @Composable (() -> Unit)? = null,
    text: @Composable (() -> Unit)? = null,
    properties: DialogProperties = DialogProperties(),
) {
    AlertDialog(
        onDismissRequest = onDismissRequest,
        // The one slot every alert has; the scrim draws nothing in it.
        confirmButton = {
            DialogScrim()
            confirmButton()
        },
        modifier = modifier,
        dismissButton = dismissButton,
        icon = icon,
        title = title,
        text = text,
        properties = properties,
    )
}
