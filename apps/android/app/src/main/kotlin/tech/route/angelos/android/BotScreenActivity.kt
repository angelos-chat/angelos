package tech.route.angelos.android

import android.content.Context
import android.content.Intent
import android.graphics.Paint
import android.graphics.RectF
import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.core.DisplayLeaseHolder
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.BotScreenKey
import tech.route.angelos.android.model.BotScreenState
import tech.route.angelos.android.model.ScreenCanvas
import tech.route.angelos.android.model.ScreenPhase
import tech.route.angelos.android.model.ScreenRules
import tech.route.angelos.android.model.ThemeMode
import tech.route.angelos.android.platform.ScreenFrameRenderer

/**
 * Bot Screen, watch only (`ScreenViews.swift`): one activity per bot, in its own task (a document
 * keyed by the bot), so it can sit beside the chat in split screen or a desktop window. It reads
 * the status while on screen and closes the stream when it leaves the screen; nothing here ever
 * sends input.
 */
class BotScreenActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val key = keyOf(intent)
        if (key == null) {
            finish()
            return
        }
        val app = application as HermesApplication
        setContent {
            val model by produceState<AppModel?>(initialValue = null, app) { value = app.appModel.await() }
            model?.let { ScreenRoot(it, key) }
        }
    }

    companion object {
        private const val EXTRA_GATEWAY = "tech.route.angelos.android.extra.SCREEN_GATEWAY"
        private const val EXTRA_PROFILE = "tech.route.angelos.android.extra.SCREEN_PROFILE"

        /** Opens (or brings back) the bot's Screen in its own task, beside the app where it fits. */
        fun intent(context: Context, key: BotScreenKey): Intent =
            Intent(context, BotScreenActivity::class.java)
                // One document per bot: `documentLaunchMode="intoExisting"` matches on the data.
                .setData(
                    Uri.Builder().scheme("talarim-screen").authority("bot")
                        .appendPath(key.gatewayId).appendPath(key.profile).build(),
                )
                .putExtra(EXTRA_GATEWAY, key.gatewayId)
                .putExtra(EXTRA_PROFILE, key.profile)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_DOCUMENT or Intent.FLAG_ACTIVITY_LAUNCH_ADJACENT)

        fun keyOf(intent: Intent?): BotScreenKey? {
            val gateway = intent?.getStringExtra(EXTRA_GATEWAY) ?: return null
            val profile = intent.getStringExtra(EXTRA_PROFILE) ?: return null
            return BotScreenKey(gateway, profile)
        }
    }
}

@Composable
private fun ScreenRoot(model: AppModel, key: BotScreenKey) {
    val screens = model.chat.screens
    LifecycleEventEffect(Lifecycle.Event.ON_START) {
        screens.pixelFormat = ScreenFrameRenderer.nativeFormat
        screens.opened(key)
    }
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) { screens.closed(key) }
    val themeMode by model.themeMode.collectAsStateWithLifecycle()
    val useDynamicColor by model.useDynamicColor.collectAsStateWithLifecycle()
    val dark = when (themeMode) {
        ThemeMode.System -> isSystemInDarkTheme()
        ThemeMode.Light -> false
        ThemeMode.Dark -> true
    }
    val all by screens.screens.collectAsStateWithLifecycle()
    val state = all[key] ?: BotScreenState()
    AngelosTheme(darkTheme = dark, useDynamicColor = useDynamicColor) {
        Surface(Modifier.fillMaxSize()) {
            Column(Modifier.fillMaxSize().safeDrawingPadding()) {
                ScreenToolbar(screens.title(key), state, onReconnect = { screens.reconnect(key) })
                Box(Modifier.weight(1f).fillMaxWidth()) {
                    ScreenContent(model, key, state)
                }
            }
        }
    }
}

@Composable
private fun ScreenToolbar(title: String, state: BotScreenState, onReconnect: () -> Unit) {
    Row(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Column(Modifier.weight(1f)) {
            Text(title, style = MaterialTheme.typography.titleMedium, maxLines = 1)
            ScreenRules.displayLabel(state.status)?.let {
                Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        if (state.status?.running == true) {
            val human = state.lease?.holder == DisplayLeaseHolder.HUMAN
            val reason = state.lease?.reason.orEmpty()
            Text(
                ScreenRules.controlLabel(state.lease),
                style = MaterialTheme.typography.labelMedium,
                color = if (human) MaterialTheme.colorScheme.tertiary else MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.semantics {
                    contentDescription = if (human && reason.isNotEmpty()) reason else "You are watching; nothing you do here reaches the screen."
                }.testTag("screen-control-label"),
            )
        }
        if (state.phase is ScreenPhase.Live || state.phase is ScreenPhase.Ended) {
            OutlinedButton(onClick = onReconnect, modifier = Modifier.testTag("screen-reconnect")) { Text("Reconnect") }
        }
    }
}

@Composable
private fun ScreenContent(model: AppModel, key: BotScreenKey, state: BotScreenState) {
    val screens = model.chat.screens
    when (val phase = state.phase) {
        ScreenPhase.Checking -> Centered {
            CircularProgressIndicator()
            Text("Checking the screen…")
        }
        is ScreenPhase.Failed -> Centered {
            Text("Couldn’t read the screen", style = MaterialTheme.typography.titleMedium)
            Text(phase.message, textAlign = TextAlign.Center)
            Button(onClick = { screens.launchRefreshStatus(key) }) { Text("Try Again") }
        }
        ScreenPhase.NeedsNewerHermes -> Centered {
            Text("Screen needs a newer Hermes", style = MaterialTheme.typography.titleMedium)
            Text("Update the bot’s Hermes to use Screen.", textAlign = TextAlign.Center)
        }
        ScreenPhase.Unsupported -> Centered {
            Text("No bot screen on this host", style = MaterialTheme.typography.titleMedium)
            Text("Bot screens run on Linux gateway hosts. This bot uses the host’s own display.", textAlign = TextAlign.Center)
        }
        is ScreenPhase.NotInstalled -> Centered {
            Text("Screen isn’t installed", style = MaterialTheme.typography.titleMedium)
            val command = phase.command
            if (command != null) {
                Text("The gateway host needs TigerVNC and the Xfce core to give this bot a screen. Run on the host:", textAlign = TextAlign.Center)
                SelectionContainer {
                    Surface(color = MaterialTheme.colorScheme.surfaceVariant, shape = MaterialTheme.shapes.small) {
                        Text(command, fontFamily = FontFamily.Monospace, modifier = Modifier.padding(8.dp))
                    }
                }
            } else {
                Text("No supported package manager (apt, dnf, pacman) was found on the gateway host.", textAlign = TextAlign.Center)
            }
        }
        is ScreenPhase.Off -> Centered {
            Text("Screen is off", style = MaterialTheme.typography.titleMedium)
            Text(phase.blocker ?: "Start this bot’s desktop to watch what it does.", textAlign = TextAlign.Center)
            Button(
                onClick = { screens.launchStart(key) },
                enabled = !state.starting && phase.blocker == null,
                modifier = Modifier.testTag("screen-start"),
            ) { Text(if (state.starting) "Starting…" else "Start Screen") }
            state.actionError?.let { Text(it, color = MaterialTheme.colorScheme.error, textAlign = TextAlign.Center) }
        }
        ScreenPhase.Connecting, ScreenPhase.Live, is ScreenPhase.Ended -> LiveScreen(
            canvas = screens.canvas(key),
            phase = phase,
            onReconnect = { screens.reconnect(key) },
        )
    }
}

@Composable
private fun Centered(content: @Composable () -> Unit) {
    Column(
        modifier = Modifier.fillMaxSize().padding(24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
    ) { content() }
}

/**
 * The picture, scaled to fit with its aspect kept, pinch to zoom (double tap resets), under
 * "Connecting…" or the end banner. Each new canvas revision redraws only this canvas.
 */
@Composable
internal fun LiveScreen(canvas: ScreenCanvas, phase: ScreenPhase, onReconnect: () -> Unit) {
    val renderer = remember(canvas) { ScreenFrameRenderer() }
    val revision = canvas.revision.collectAsStateWithLifecycle()
    val paint = remember { Paint(Paint.FILTER_BITMAP_FLAG) }
    var zoom by remember { mutableFloatStateOf(1f) }
    var pan by remember { mutableStateOf(Offset.Zero) }
    Box(Modifier.fillMaxSize().background(Color.Black)) {
        Canvas(
            Modifier
                .fillMaxSize()
                .pointerInput(Unit) {
                    detectTapGestures(onDoubleTap = {
                        zoom = 1f
                        pan = Offset.Zero
                    })
                }
                .pointerInput(Unit) {
                    detectTransformGestures { _, panChange, zoomChange, _ ->
                        zoom = (zoom * zoomChange).coerceIn(1f, 6f)
                        pan = if (zoom == 1f) Offset.Zero else pan + panChange
                    }
                }
                .graphicsLayer {
                    scaleX = zoom
                    scaleY = zoom
                    translationX = pan.x
                    translationY = pan.y
                }
                .semantics { contentDescription = "The bot’s screen" }
                .testTag("screen-canvas"),
        ) {
            // Read in the draw phase: a new frame invalidates the drawing, not the composition.
            revision.value
            val bitmap = renderer.render(canvas) ?: return@Canvas
            val scale = minOf(size.width / bitmap.width, size.height / bitmap.height)
            val w = bitmap.width * scale
            val h = bitmap.height * scale
            val left = (size.width - w) / 2
            val top = (size.height - h) / 2
            drawIntoCanvas { it.nativeCanvas.drawBitmap(bitmap, null, RectF(left, top, left + w, top + h), paint) }
        }
        if (phase == ScreenPhase.Connecting) {
            Surface(shape = MaterialTheme.shapes.small, modifier = Modifier.align(Alignment.Center)) {
                Row(Modifier.padding(10.dp), verticalAlignment = Alignment.CenterVertically) {
                    CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                    Spacer(Modifier.size(8.dp))
                    Text("Connecting to the screen…")
                }
            }
        }
        if (phase is ScreenPhase.Ended) {
            Surface(Modifier.align(Alignment.BottomCenter).fillMaxWidth()) {
                Row(Modifier.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text("Screen stream ended", style = MaterialTheme.typography.titleSmall)
                        if (phase.reason != "Screen stream ended") {
                            SelectionContainer { Text(phase.reason, style = MaterialTheme.typography.bodySmall) }
                        }
                    }
                    Button(onClick = onReconnect) { Text("Reconnect") }
                }
            }
        }
    }
}
