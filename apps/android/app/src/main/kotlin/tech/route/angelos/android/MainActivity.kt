package tech.route.angelos.android

import android.Manifest
import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.P2pPairingInbox
import tech.route.angelos.android.model.ShareInbox
import tech.route.angelos.android.model.ThemeMode
import tech.route.angelos.android.platform.AndroidNotificationDeliverer
import tech.route.angelos.android.ui.PermissionOnboardingHost
import tech.route.angelos.android.ui.AngelosApp

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val app = application as HermesApplication
        app.notifications.handleIntent(intent)
        setContent {
            val model by produceState<AppModel?>(initialValue = null, app) {
                value = app.appModel.await()
            }
            AppRoot(model, app.notifications, app.pairingInbox, app.shareInbox)
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        (application as? HermesApplication)?.notifications?.handleIntent(intent)
    }
}

@Composable
private fun AppRoot(
    model: AppModel?,
    notifications: AndroidNotificationDeliverer,
    pairingInbox: P2pPairingInbox,
    shareInbox: ShareInbox,
) {
    if (model == null) {
        AngelosTheme {
            Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                CircularProgressIndicator()
            }
        }
        return
    }
    // Process-wide foreground/background across MainActivity and BotScreenActivity is driven by
    // HermesApplication's ActivityLifecycleCallbacks so opening a Bot Screen never suspends P2P.
    val shouldPromptNotifications by notifications.shouldPromptPermission.collectAsStateWithLifecycle()
    val notificationPermissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        notifications.onPermissionRequestResult(granted)
    }
    LaunchedEffect(shouldPromptNotifications) {
        if (shouldPromptNotifications) {
            notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }
    val themeMode by model.themeMode.collectAsStateWithLifecycle()
    val useDynamicColor by model.useDynamicColor.collectAsStateWithLifecycle()
    val darkTheme = when (themeMode) {
        ThemeMode.System -> isSystemInDarkTheme()
        ThemeMode.Light -> false
        ThemeMode.Dark -> true
    }
    AngelosTheme(darkTheme = darkTheme, useDynamicColor = useDynamicColor) {
        AngelosApp(model, pairingInbox, shareInbox)
        // First run: local network, notifications and camera, asked up front (PLAN item 11).
        PermissionOnboardingHost(model)
    }
}
