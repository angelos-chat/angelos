package tech.route.angelos.android.ui

import android.text.InputType
import android.view.inputmethod.EditorInfo
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.TextObfuscationMode
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedSecureTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.InterceptPlatformTextInput
import androidx.compose.ui.platform.PlatformTextInputMethodRequest
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.designsystem.BusyRing
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.PromptAnswer
import tech.route.angelos.android.model.SecureInputRequest
import tech.route.angelos.android.platform.SecureWindow
import tech.route.angelos.android.platform.secretDialogProperties

/**
 * Whether the attached chat's sudo / secret prompt is on screen. It presents by itself (macOS
 * `SecureInputPresenter`); Back hides it behind the pending bar, whose tap brings it back with an
 * empty field.
 */
@Stable
internal class SecureInputPresentation {
    /** The request the user hid with Back. */
    var hiddenRequestId by mutableStateOf<String?>(null)

    fun shows(request: SecureInputRequest?): Boolean = request != null && request.requestId != hiddenRequestId

    /** A prompt waits that is not on screen: the pending bar stands for it. */
    fun hidden(request: SecureInputRequest?): Boolean = request != null && !shows(request)

    fun reopen() {
        hiddenRequestId = null
    }
}

@Composable
internal fun rememberSecureInputPresentation(key: Any): SecureInputPresentation = remember(key) { SecureInputPresentation() }

/** Shows [request] in a [SecureInputSheet] while [presentation] says so, answering through [chat]. */
@Composable
internal fun SecureInputPresenter(chat: ChatController, request: SecureInputRequest?, presentation: SecureInputPresentation) {
    if (request == null || !presentation.shows(request)) return
    val answers by chat.secureInputAnswers.collectAsStateWithLifecycle()
    // A new request starts from a new, empty field.
    key(request.requestId) {
        SecureInputSheet(
            request = request,
            answer = answers[request.requestId],
            onAnswer = { value -> chat.launchRespondSecureInput(request, value) },
            onHide = { presentation.hiddenRequestId = request.requestId },
        )
    }
}

/**
 * The masked sudo password / credential prompt (macOS `SecureInputSheet`, desktop's `SudoDialog` /
 * `SecretDialog`): the command a sudo password is for (or a note that the agent named none), a
 * masked field, Cancel (an empty answer) and Send. The dialog and the activity window behind it
 * are `FLAG_SECURE` while it shows, so neither screenshots nor Recents see it. What is typed lives
 * only in this field: not in saved state, the draft, the chat cache or a log; it is cleared on
 * Send, on Cancel, when the sheet goes and when the app leaves the screen (the sheet itself stays,
 * so Recents' snapshot is still blank). Back hides the sheet without answering.
 */
@Composable
internal fun SecureInputSheet(
    request: SecureInputRequest,
    answer: PromptAnswer?,
    onAnswer: (String) -> Unit,
    onHide: () -> Unit,
) {
    // Not `rememberTextFieldState()`: that one is written to the activity's saved state.
    val field = remember { TextFieldState() }
    DisposableEffect(field) {
        onDispose { field.clearText() }
    }
    // Composition pauses while the activity is stopped, so this clears it there and then.
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) { field.clearText() }
    val sending = answer is PromptAnswer.Sending
    val canSend = !sending && (request.kind is SecureInputRequest.Kind.Sudo || field.text.isNotEmpty())
    val respond = { value: String ->
        field.clearText()
        onAnswer(value)
    }
    val send = { if (canSend) respond(field.text.toString()) }
    val focus = remember { FocusRequester() }

    SecureWindow()
    AngelosDialog(onDismissRequest = onHide, properties = secretDialogProperties(dismissOnClickOutside = false)) {
        val title = stringResource(
            when (request.kind) {
                is SecureInputRequest.Kind.Sudo -> R.string.chat_secure_sudo_title
                is SecureInputRequest.Kind.Secret -> R.string.chat_secure_secret_title
            },
        )
        Surface(
            shape = RoundedCornerShape(28.dp),
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
            modifier = Modifier.widthIn(max = 480.dp).semantics { paneTitle = title }.testTag("secure-input-sheet"),
        ) {
            Column(
                Modifier.verticalScroll(rememberScrollState()).padding(24.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                SecureInputHeader(request, title)
                Text(
                    secureInputMessage(request),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                request.command?.let { command ->
                    if (command.isEmpty()) {
                        Text(
                            stringResource(R.string.chat_secure_command_unavailable),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    } else {
                        ToolCodeBlock(stringResource(R.string.chat_tool_command), command, Modifier.heightIn(max = 160.dp).testTag("secure-input-command"))
                    }
                }
                val placeholder = when (val kind = request.kind) {
                    is SecureInputRequest.Kind.Sudo -> stringResource(R.string.chat_secure_sudo_placeholder)
                    is SecureInputRequest.Kind.Secret -> kind.envVar.ifEmpty { stringResource(R.string.chat_secure_secret_placeholder) }
                }
                NoPersonalizedLearning {
                    OutlinedSecureTextField(
                        state = field,
                        enabled = !sending,
                        label = { Text(placeholder) },
                        textObfuscationMode = TextObfuscationMode.Hidden,
                        keyboardOptions = KeyboardOptions(
                            keyboardType = KeyboardType.Password,
                            autoCorrectEnabled = false,
                            imeAction = ImeAction.Send,
                        ),
                        onKeyboardAction = { send() },
                        modifier = Modifier.fillMaxWidth().focusRequester(focus).testTag("secure-input-field"),
                    )
                }
                if (answer is PromptAnswer.Failed) {
                    Text(
                        stringResource(R.string.chat_prompt_failed, answer.message),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }.testTag("secure-input-failed"),
                    )
                }
                Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (sending) {
                        BusyRing(size = 18.dp)
                        Text(
                            stringResource(R.string.chat_composer_sending),
                            style = MaterialTheme.typography.bodySmall,
                            modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                        )
                        Spacer(Modifier.weight(1f))
                    }
                    TextButton(onClick = { respond("") }, enabled = !sending, modifier = Modifier.testTag("secure-input-cancel")) {
                        Text(stringResource(R.string.chat_secure_cancel))
                    }
                    Button(onClick = send, enabled = canSend, modifier = Modifier.testTag("secure-input-send")) {
                        Text(stringResource(R.string.chat_send))
                    }
                }
            }
        }
        LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
    }
}

@Composable
private fun SecureInputHeader(request: SecureInputRequest, title: String) {
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
        when (request.kind) {
            is SecureInputRequest.Kind.Sudo -> Icon(Icons.Filled.Lock, null, tint = MaterialTheme.colorScheme.primary)
            is SecureInputRequest.Kind.Secret -> Icon(painterResource(R.drawable.ic_secure_key), null, tint = MaterialTheme.colorScheme.primary)
        }
        Column {
            Text(title, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            // A secret's variable name, as the gateway gave it (macOS shows it as the title).
            (request.kind as? SecureInputRequest.Kind.Secret)?.envVar?.takeIf { it.isNotEmpty() }?.let {
                Text(it, style = codeStyle(MaterialTheme.typography.labelMedium), color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }
}

@Composable
private fun secureInputMessage(request: SecureInputRequest): String = when (val kind = request.kind) {
    is SecureInputRequest.Kind.Sudo -> stringResource(R.string.chat_secure_sudo_message)
    is SecureInputRequest.Kind.Secret -> kind.prompt.ifEmpty { stringResource(R.string.chat_secure_secret_message) }
}

/**
 * What is typed here may not be learned, suggested, or autocorrected by the keyboard
 * (`IME_FLAG_NO_PERSONALIZED_LEARNING` + `TYPE_TEXT_FLAG_NO_SUGGESTIONS`, no autocorrect): a
 * password, token, passphrase, or invite secret. Compose has no option for personalized learning,
 * so the request that starts the input method adds the flags to its `EditorInfo`.
 */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
internal fun NoPersonalizedLearning(content: @Composable () -> Unit) {
    InterceptPlatformTextInput(
        interceptor = { request, nextHandler ->
            val private = PlatformTextInputMethodRequest { outAttributes ->
                request.createInputConnection(outAttributes).also {
                    outAttributes.imeOptions = outAttributes.imeOptions or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
                    if (outAttributes.inputType and InputType.TYPE_MASK_CLASS == InputType.TYPE_CLASS_TEXT) {
                        outAttributes.inputType =
                            (outAttributes.inputType or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS) and
                                InputType.TYPE_TEXT_FLAG_AUTO_CORRECT.inv()
                    }
                }
            }
            nextHandler.startInputMethod(private)
        },
        content = content,
    )
}
