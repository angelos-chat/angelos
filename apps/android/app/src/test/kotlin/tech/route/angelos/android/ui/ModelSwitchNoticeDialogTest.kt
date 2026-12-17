package tech.route.angelos.android.ui

import androidx.compose.runtime.Composable
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.designsystem.AngelosTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class ModelSwitchNoticeDialogTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private fun show(content: @Composable () -> Unit) = compose.runOnUiThread {
        compose.activity.setContentView(ComposeView(compose.activity).apply { setContent(content) })
    }

    @Test
    fun rendersParsedNoticeAndSwitchAnywayCallsConfirm() {
        val rawMessage = """
            !!! LARGE CONTEXT MODEL SWITCH !!!

            This session holds ~337,103 tokens of context.
            Switching to claude-opus-5-5 makes the next reply re-read all of it uncached (providers key prompt caches per model) — a one-time full-price input cost.

            Threshold: model.switch_context_confirm_tokens (currently 100,000; 0 disables this check).
            Confirm only if you intend to switch now.
        """.trimIndent()

        var confirmed = 0
        var dismissed = 0

        show {
            AngelosTheme(darkTheme = true) {
                ModelSwitchNoticeDialog(
                    message = rawMessage,
                    targetModel = "claude-opus-5-5",
                    onDismiss = { dismissed++ },
                    onConfirm = { confirmed++ },
                )
            }
        }
        compose.waitForIdle()

        compose.onNodeWithText("Switch to claude-opus-5-5?").assertIsDisplayed()
        compose.onNodeWithText("Large context").assertIsDisplayed()
        compose.onNodeWithText(
            "This chat holds about 337K tokens. The next reply re-reads all of it without the cache, a one-time full-price input cost.",
        ).assertIsDisplayed()
        compose.onNodeWithText(
            "Asks above 100K tokens. Change model.switch_context_confirm_tokens in the gateway config, 0 turns this off.",
        ).assertIsDisplayed()

        compose.onNodeWithText("Switch anyway").performClick()
        assertEquals(1, confirmed)
        assertEquals(0, dismissed)
    }

    @Test
    fun rendersCostNoticeWithUnknownInputAndSuggestion() {
        val rawMessage = """
            !!! EXPENSIVE MODEL WARNING !!!

            openai/gpt-5.5-pro has known pricing above Hermes' safety threshold.
            Input tokens: unknown
            Output tokens: ${'$'}120.00/M
            Threshold: more than ${'$'}20/M input tokens or more than ${'$'}100/M output tokens.
            did you mean to select openai/gpt-5.5?
            Confirm only if you intend to use this model.
        """.trimIndent()

        show {
            AngelosTheme(darkTheme = true) {
                ModelSwitchNoticeDialog(
                    message = rawMessage,
                    targetModel = "openai/gpt-5.5-pro",
                    onDismiss = {},
                    onConfirm = {},
                )
            }
        }
        compose.waitForIdle()

        compose.onNodeWithText("Switch to openai/gpt-5.5-pro?").assertIsDisplayed()
        compose.onNodeWithText("Expensive model").assertIsDisplayed()
        compose.onNodeWithText(
            "openai/gpt-5.5-pro costs unknown input and \$120.00 output per million tokens. did you mean to select openai/gpt-5.5?",
        ).assertIsDisplayed()
        compose.onNodeWithText("Asks above \$20/M input or \$100/M output.").assertIsDisplayed()
    }

    @Test
    fun cancelCallsDismiss() {
        var confirmed = 0
        var dismissed = 0

        show {
            AngelosTheme(darkTheme = false) {
                ModelSwitchNoticeDialog(
                    message = "The gateway requires confirmation for this model.",
                    targetModel = "",
                    onDismiss = { dismissed++ },
                    onConfirm = { confirmed++ },
                )
            }
        }
        compose.waitForIdle()

        compose.onNodeWithText("Switch model?").assertIsDisplayed()
        compose.onNodeWithText("Cancel").performClick()
        assertEquals(0, confirmed)
        assertEquals(1, dismissed)
    }
}
