package tech.route.angelos.android.ui

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.GroupAttachment
import tech.route.angelos.android.core.GroupPendingSend
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.GroupReply
import tech.route.angelos.android.model.GroupRoomScreen
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w320dp-h720dp")
class GroupComposerTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @Test
    fun aRoomTypesInTheChatComposerAndKeepsItsOwnRules() {
        val notes = GroupAttachment("a1", "file", "notes.txt", "text/plain", 2_048u)
        var screen by mutableStateOf(
            GroupRoomScreen(attachments = listOf(notes), reply = GroupReply("Ana", "Can you check the logs?", "t1", "ana")),
        )
        val removed = mutableListOf<String>()
        var picks = 0
        var replyCancelled = false
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        GroupComposerBar(
                            screen = screen,
                            uploads = true,
                            onDraftChange = { screen = screen.copy(draft = it) },
                            onSend = {},
                            onAttach = { picks++ },
                            onRemoveAttachment = { removed += it },
                            onCancelReply = { replyCancelled = true },
                        )
                    }
                }
            })
        }
        // Build 6's container, field, attach button and round Send, with the room's placeholder.
        compose.onNodeWithTag("chat-composer-box").assertIsDisplayed()
        compose.onNodeWithText("Message the group — @mention to assign").assertIsDisplayed()
        compose.onNodeWithText("Replying to Ana").assertIsDisplayed()
        compose.onNodeWithText("notes.txt").assertIsDisplayed()
        compose.onNodeWithTag("group-composer").performTextInput("@ana done")
        assertEquals("@ana done", screen.draft)
        compose.onNodeWithContentDescription("Attach files").assertIsEnabled().performClick()
        assertEquals(1, picks)
        compose.onNodeWithContentDescription("Remove notes.txt").performClick()
        assertEquals(listOf("a1"), removed)
        compose.onNodeWithContentDescription("Cancel Reply").performClick()
        assertEquals(true, replyCancelled)
        // Not seated in a running room: nothing to send to yet.
        compose.onNodeWithContentDescription("Send").assertIsNotEnabled()

        // An unconfirmed send locks the draft and its files, and Send reads Retry.
        compose.runOnIdle {
            screen = screen.copy(pending = GroupPendingSend("e1", "@ana done", "t1", listOf(notes), 1u, false), restoredPending = true)
        }
        compose.onNodeWithContentDescription("Retry").assertIsDisplayed()
        compose.onNodeWithTag("group-composer").assertIsNotEnabled()
        compose.onNodeWithContentDescription("Attach files").assertIsNotEnabled()
        compose.onNodeWithContentDescription("Remove notes.txt").assertIsNotEnabled()
        compose.onNodeWithText("An unconfirmed send was restored. Retry it before sending another message.").assertIsDisplayed()
    }

    @Test
    fun aGatewayWithoutGroupUploadsSaysSo() {
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        GroupComposerBar(GroupRoomScreen(), uploads = false, {}, {}, {}, {}, {})
                    }
                }
            })
        }
        compose.onNodeWithContentDescription("This gateway does not take files in group chats").assertIsNotEnabled()
    }
}
