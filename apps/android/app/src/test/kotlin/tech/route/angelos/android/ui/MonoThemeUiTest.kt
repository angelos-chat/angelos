package tech.route.angelos.android.ui

import android.provider.Settings
import android.view.View
import android.view.Window
import android.view.WindowManager
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.foundation.text.selection.TextSelectionColors
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasProgressBarRangeInfo
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogWindowProvider
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.designsystem.BusyRing
import tech.route.angelos.android.designsystem.MonoPalette
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.designsystem.AngelosColors
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.ChatAttachmentDraft
import tech.route.angelos.android.model.ConnectionState
import kotlin.math.abs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Spec §1, §2, §7: the Mono palette and motion as the app draws them. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class MonoThemeUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private fun show(content: @Composable () -> Unit) = compose.runOnUiThread {
        compose.activity.setContentView(ComposeView(compose.activity).apply { setContent(content) })
    }

    @Test
    fun theBrandPaletteIsMonoInLightAndDark() {
        val schemes = arrayOfNulls<ColorScheme>(2)
        val extras = arrayOfNulls<AngelosColors>(2)
        show {
            AngelosTheme(darkTheme = false) {
                schemes[0] = MaterialTheme.colorScheme
                extras[0] = AngelosTheme.colors
            }
            AngelosTheme(darkTheme = true) {
                schemes[1] = MaterialTheme.colorScheme
                extras[1] = AngelosTheme.colors
            }
        }
        compose.waitForIdle()
        for ((index, dark) in listOf(false, true).withIndex()) {
            val scheme = schemes[index]!!
            assertEquals(MonoPalette.Accent.of(dark), scheme.primary)
            assertEquals(MonoPalette.Window.of(dark), scheme.background)
            assertEquals(MonoPalette.Surface.of(dark), scheme.surfaceContainer)
            assertEquals(MonoPalette.SurfaceAlt.of(dark), scheme.surfaceContainerHigh)
            assertEquals(MonoPalette.Selected.of(dark), extras[index]!!.selected)
            assertEquals(dark, extras[index]!!.isDark)
        }
    }

    @Test
    fun reduceMotionIsTheAnimatorScaleSetToZero() {
        val resolver = compose.activity.contentResolver
        var reduced: Boolean? = null
        show { AngelosTheme { reduced = AngelosTheme.reduceMotion } }
        compose.waitForIdle()
        assertFalse(reduced!!)

        Settings.Global.putFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        try {
            reduced = null
            show { AngelosTheme { reduced = AngelosTheme.reduceMotion } }
            compose.waitForIdle()
            assertTrue(reduced!!)
        } finally {
            Settings.Global.putFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
        }
    }

    @Test
    fun textSelectionUsesTheAccentHandlesOverTheSelectionToken() {
        val seen = arrayOfNulls<TextSelectionColors>(2)
        show {
            AngelosTheme(darkTheme = false) { seen[0] = LocalTextSelectionColors.current }
            AngelosTheme(darkTheme = true) { seen[1] = LocalTextSelectionColors.current }
        }
        compose.waitForIdle()
        // Spec §1 SELECTION: #0A0A0B at 16 % light, #FFFFFF at 22 % dark; handles in the accent.
        val background = listOf(0x290A0A0B, 0x38FFFFFF)
        for ((index, dark) in listOf(false, true).withIndex()) {
            val colors = seen[index]!!
            assertEquals(MonoPalette.Accent.of(dark), colors.handleColor)
            assertEquals(MonoPalette.Selection.of(dark), colors.backgroundColor)
            assertEquals("%08X".format(background[index]), "%08X".format(colors.backgroundColor.toArgb()))
        }
    }

    @Test
    fun theBusyRingReadsAsWorkInProgressMovingOrStill() {
        show { AngelosTheme { BusyRing(Modifier.testTag("ring")) } }
        compose.onNodeWithTag("ring").assert(hasProgressBarRangeInfo(ProgressBarRangeInfo.Indeterminate))

        Settings.Global.putFloat(compose.activity.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        try {
            show { AngelosTheme(darkTheme = false) { BusyRing(Modifier.testTag("still-ring"), size = 24.dp) } }
            compose.onNodeWithTag("still-ring").assert(hasProgressBarRangeInfo(ProgressBarRangeInfo.Indeterminate))
            // Reduce motion: nothing turns. Two frames 300 ms apart are the same, and the ring is drawn.
            compose.waitForIdle()
            compose.mainClock.autoAdvance = false
            val first = compose.onNodeWithTag("still-ring").captureToImage().toPixelMap()
            compose.mainClock.advanceTimeBy(300)
            val second = compose.onNodeWithTag("still-ring").captureToImage().toPixelMap()
            assertEquals(first.width, second.width)
            assertEquals(first.height, second.height)
            var inked = 0
            for (x in 0 until first.width) for (y in 0 until first.height) {
                assertEquals("pixel ($x, $y)", first[x, y].toArgb(), second[x, y].toArgb())
                if (first[x, y].luminance() < 0.2f) inked++
            }
            assertTrue("the still ring is drawn in the text colour", inked > 0)
        } finally {
            compose.mainClock.autoAdvance = true
            Settings.Global.putFloat(compose.activity.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
        }
    }

    /** The window of the dialog [this] view is drawn in. */
    private fun View.dialogWindow(): Window? {
        var view: View? = this
        while (view != null) {
            if (view is DialogWindowProvider) return view.window
            view = view.parent as? View
        }
        return null
    }

    @Test
    fun everyDialogDimsByTheScrimTokenInTheAppsLightAndDark() {
        for (dark in listOf(false, true)) {
            // Forced against the device's own mode: the dim follows the app's choice.
            val scrim = MonoPalette.Scrim.of(dark).alpha
            val windows = arrayOfNulls<Window>(2)
            show {
                AngelosTheme(darkTheme = dark) {
                    AngelosDialog(onDismissRequest = {}) {
                        val view = LocalView.current
                        SideEffect { windows[0] = view.dialogWindow() }
                        Text("plain")
                    }
                }
            }
            compose.waitForIdle()
            show {
                AngelosTheme(darkTheme = dark) {
                    AngelosAlertDialog(
                        onDismissRequest = {},
                        confirmButton = { TextButton(onClick = {}) { Text("OK") } },
                        text = {
                            val view = LocalView.current
                            SideEffect { windows[1] = view.dialogWindow() }
                            Text("alert")
                        },
                    )
                }
            }
            compose.waitForIdle()
            for (window in windows) {
                val attributes = window!!.attributes
                assertEquals("dark=$dark", scrim, attributes.dimAmount, 1e-4f)
                assertEquals(if (dark) 0.43f else 0.22f, attributes.dimAmount, 0.005f)
                assertTrue(attributes.flags and WindowManager.LayoutParams.FLAG_DIM_BEHIND != 0)
            }
        }
    }

    @Test
    fun aPausedGatewaysResumeStaysReadableOnTheHighlightedRow() {
        for (dark in listOf(false, true)) {
            show {
                AngelosTheme(darkTheme = dark) {
                    GatewaySwitcherRow(
                        gateway = GatewayConfig(
                            id = "g1", name = "casa", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                            operatorName = "Ana", isActive = false, mode = "remote", sshHost = null, sshUser = null,
                            sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                            paused = true,
                        ),
                        state = ConnectionState.Disconnected,
                        highlighted = true,
                        onClick = {},
                        onResume = {},
                    )
                }
            }
            val layouts = mutableListOf<TextLayoutResult>()
            compose.onNodeWithText("Resume", useUnmergedTree = true)
                .performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
            val label = layouts.single().layoutInput.style.color
            // The accent, on the highlighted row's solid SELECTED fill (no accent fill to invert on).
            assertEquals(MonoPalette.Accent.of(dark), label)
            assertTrue(contrast(label, MonoPalette.Selected.of(dark)) >= 4.5)
        }
    }

    private fun contrast(a: Color, b: Color): Float {
        val (la, lb) = a.luminance() to b.luminance()
        return (maxOf(la, lb) + 0.05f) / (minOf(la, lb) + 0.05f)
    }

    /** The colour of a round button's fill, off its glyph: left of centre, inside the circle. */
    private fun buttonFill(tag: String): Color {
        val pixels = compose.onNodeWithTag(tag).captureToImage().toPixelMap()
        val inset = (13 * compose.density.density).toInt()
        return pixels[pixels.width / 2 - inset, pixels.height / 2]
    }

    private fun assertNear(expected: Color, actual: Color) {
        val (e, a) = expected.toArgb() to actual.toArgb()
        for (shift in listOf(16, 8, 0)) {
            assertTrue(
                "expected #%06X, got #%06X".format(e and 0xFFFFFF, a and 0xFFFFFF),
                abs((e shr shift and 0xFF) - (a shr shift and 0xFF)) <= 4,
            )
        }
    }

    @Test
    fun theComposersActionIsNeutralWhenEmptyAndFilledWithTheAccentOnceThereIsText() {
        for (dark in listOf(false, true)) {
            var draft by mutableStateOf("")
            var running by mutableStateOf(false)
            show {
                AngelosTheme(darkTheme = dark) {
                    ChatComposerBox(
                        draft = draft,
                        onDraftChange = { draft = it },
                        actions = composerActions(
                            draft, ChatAttachmentDraft(), connected = true, transcriptReady = true,
                            running = running, awaitingTurn = false, sending = false,
                        ),
                        onSend = {},
                        onStop = {},
                        onCancelUpload = {},
                        attachButton = { IconButton(onClick = {}) { Icon(Icons.Filled.Add, "Add attachment") } },
                    )
                }
            }
            compose.waitForIdle()
            // Empty: a muted glyph on the raised layer.
            assertNear(MonoPalette.SurfaceAlt.of(dark), buttonFill("composer-send"))
            // Text: the accent fill.
            compose.onNodeWithTag("chat-composer").performTextInput("Hello")
            compose.waitForIdle()
            assertNear(MonoPalette.Accent.of(dark), buttonFill("composer-send"))
            // A turn running with nothing typed: Stop, accent-filled.
            draft = ""
            running = true
            compose.waitForIdle()
            assertNear(MonoPalette.Accent.of(dark), buttonFill("composer-stop"))
        }
    }
}
