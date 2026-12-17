package tech.route.angelos.android.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ApprovalButton
import tech.route.angelos.android.core.ApprovalButtonRole
import tech.route.angelos.android.core.ApprovalLayout
import tech.route.angelos.android.core.ClarifyQuestion
import tech.route.angelos.android.core.approvalButtons
import tech.route.angelos.android.core.approvalCommandFoldedLines
import tech.route.angelos.android.core.clarifyQuickPick
import tech.route.angelos.android.designsystem.BusyRing
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.generated.MonoTokens
import tech.route.angelos.android.model.ApprovalRequest
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ClarifyRequest
import tech.route.angelos.android.model.PromptAnswer
import tech.route.angelos.android.model.SecureInputRequest
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * What the timeline's rows can do in one chat: answer its approvals and questions, open its files
 * and links. Made once per chat, so a row that did not change still skips recomposition; the cards
 * that act through the gateway read [connected].
 */
@Stable
internal class TimelineActions(
    val promptAnswers: StateFlow<Map<String, PromptAnswer>> = MutableStateFlow(emptyMap()),
    val onApprove: (ApprovalRequest, String) -> Unit = { _, _ -> },
    val onClarify: (ClarifyRequest, Map<String, String>?) -> Unit = { _, _ -> },
    val files: MessageFileActions = MessageFileActions(),
    /** A message's Rewind to here… (asks first), Branch from here and, under the newest reply, Retry. */
    val onRewind: (ChatMessage) -> Unit = {},
    val onBranch: (ChatMessage) -> Unit = {},
    val onRetry: (ChatMessage) -> Unit = {},
    val onSwitchModel: () -> Unit = {},
    /** A tap on a link in a reply: it opens, or asks first when its site is not trusted. */
    val onOpenLink: (String) -> Unit = {},
) {
    var connected by mutableStateOf(true)

    /**
     * The chat is idle on its live history (no turn, no edit, not a cached copy): with [connected],
     * a message may offer Rewind, Branch and Retry (core rule R7).
     */
    var idle by mutableStateOf(false)

    /** What each question card has picked and typed so far: a lazy row forgets its own state when it scrolls away. */
    val clarifyPicks = mutableStateMapOf<String, Set<String>>()
    val clarifyTexts = mutableStateMapOf<String, String>()
}

internal val LocalTimelineActions = staticCompositionLocalOf { TimelineActions() }

/** The pick that stands for a single-choice question's "Other…": the answer is then the typed text. */
private const val OTHER = "\u0000other"


// MARK: - Approval (README §2 Approval)

/** How much of an approval's reason the card draws before it folds the rest behind "Show full request". */
private const val REASON_PREVIEW_LINES = 3

/**
 * An approval the turn waits on (README §2, owner decision: inline + the pending bar): SURFACE r15
 * on a WARNING hairline, the shield, "Approval required" and one line on why; the description; the
 * command as `$ …` on SURFACE_ALT with Copy, wrapped, left to right; then the choices the gateway
 * offers in a 2 × 2 grid (core rule R8): Reject · Allow once / Allow for session · Always allow,
 * Allow once filled, Reject in DANGER words. Answered, it folds to its outcome.
 *
 * A long command (past the core's four lines) or reason is drawn folded, and "Show full request"
 * opens all of it; only the drawing is folded, so what is read, copied and answered is the request
 * as the gateway sent it. Opening or folding never answers anything.
 */
@Composable
internal fun ApprovalCard(request: ApprovalRequest) {
    val resolution = request.resolution
    if (resolution != null) {
        ResolvedApproval(request, resolution)
        return
    }
    val actions = LocalTimelineActions.current
    val answer by actions.promptAnswers.collectAsStateWithLifecycle()
    val state = answer[request.id]
    val sending = state as? PromptAnswer.Sending
    val enabled = sending == null && actions.connected
    val colors = AngelosTheme.colors
    // Kept with the row when it scrolls out of the list and back.
    var expanded by rememberSaveable(request.id) { mutableStateOf(false) }
    var reasonCut by remember(request.id, request.description) { mutableStateOf(false) }
    var commandCut by remember(request.id, request.command) { mutableStateOf(false) }
    PromptCard(colors.warning.copy(alpha = 0.6f), Modifier.testTag("approval-card").semantics { liveRegion = LiveRegionMode.Polite }) {
        PromptHeader(
            R.drawable.ic_mono_shield, colors.warning,
            stringResource(R.string.chat_approval_title),
            stringResource(R.string.chat_approval_subtitle, LocalBotAttribution.current?.displayName ?: "Hermes"),
        )
        if (request.description.isNotBlank()) {
            SelectionContainer {
                Text(
                    request.description,
                    style = promptTextStyle(),
                    color = colors.text,
                    maxLines = if (expanded) Int.MAX_VALUE else REASON_PREVIEW_LINES,
                    overflow = TextOverflow.Ellipsis,
                    onTextLayout = { if (!expanded) reasonCut = it.hasVisualOverflow },
                    modifier = Modifier.testTag("approval-reason"),
                )
            }
        }
        if (request.command.isNotBlank()) {
            ApprovalCommand(request.command, expanded) { commandCut = it }
        }
        if (expanded || reasonCut || commandCut) {
            val shown = stringResource(R.string.chat_approval_state_expanded)
            val folded = stringResource(R.string.chat_approval_state_collapsed)
            Text(
                stringResource(if (expanded) R.string.chat_approval_collapse else R.string.chat_approval_expand),
                Modifier
                    .clip(RoundedCornerShape(8.dp))
                    .clickable { expanded = !expanded }
                    .heightIn(min = 40.dp)
                    .padding(vertical = 10.dp)
                    .testTag("approval-expand")
                    .semantics { stateDescription = if (expanded) shown else folded },
                style = MaterialTheme.typography.labelLarge.copy(textDecoration = TextDecoration.Underline),
                color = colors.text,
            )
        }
        val buttons = remember(request.choices) { approvalButtons(request.choices, ApprovalLayout.GRID) }
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            for (row in buttons.chunked(2)) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    for (button in row) {
                        ApprovalButton(button, enabled, sending?.choice == button.choice, Modifier.weight(1f)) {
                            actions.onApprove(request, button.choice)
                        }
                    }
                    if (row.size == 1) Spacer(Modifier.weight(1f))
                }
            }
        }
        PromptStatus(state) { failed -> failed.choice?.let { actions.onApprove(request, it) } }
    }
}

@Composable
private fun ApprovalButton(button: ApprovalButton, enabled: Boolean, sending: Boolean, modifier: Modifier, onClick: () -> Unit) {
    val label = approvalLabel(button.choice)
    val tag = Modifier.testTag("approval-choice-${button.choice}")
    PromptButton(
        label = label,
        role = when (button.role) {
            ApprovalButtonRole.PRIMARY -> PromptButtonRole.Primary
            ApprovalButtonRole.SECONDARY -> PromptButtonRole.Secondary
            ApprovalButtonRole.DESTRUCTIVE -> PromptButtonRole.Destructive
        },
        enabled = enabled,
        sending = sending,
        onClick = onClick,
        modifier = modifier.then(tag),
    )
}

@Composable
private fun approvalLabel(choice: String): String = when (choice) {
    "once" -> stringResource(R.string.chat_approval_once)
    "session" -> stringResource(R.string.chat_approval_session)
    "always" -> stringResource(R.string.chat_approval_always)
    "deny" -> stringResource(R.string.chat_approval_deny)
    else -> choice.replaceFirstChar { it.titlecase() }
}

/**
 * The command an approval asks about: `$ …` in JetBrains Mono on SURFACE_ALT r10 with Copy,
 * highlighted, left to right in any locale and wrapped at spaces, so the end of a long line is read
 * rather than scrolled to. Folded it draws the core's [approvalCommandFoldedLines] and lets the
 * list scroll past it; open, all of it in a box of bounded height that scrolls. [onCut] says
 * whether the folded drawing leaves part of it out, which is when the card offers to open it.
 */
@Composable
private fun ApprovalCommand(command: String, expanded: Boolean, onCut: (Boolean) -> Unit) {
    val colors = AngelosTheme.colors
    val scroll = rememberScrollState()
    val shown = "$ $command"
    val highlighted = rememberHighlight(shown, "sh")
    val folded = remember { approvalCommandFoldedLines().toInt() }
    CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr) {
        Row(
            Modifier
                .testTag("approval-command")
                .fillMaxWidth()
                .clip(RoundedCornerShape(10.dp))
                .background(colors.surfaceAlt)
                .padding(start = 12.dp, top = 9.dp, bottom = 9.dp),
            verticalAlignment = Alignment.Top,
        ) {
            Box(
                Modifier
                    .weight(1f)
                    .testTag("approval-command-box")
                    .then(if (expanded) Modifier.heightIn(max = 240.dp).verticalScroll(scroll) else Modifier),
            ) {
                SelectionContainer {
                    Text(
                        highlighted ?: AnnotatedString(shown),
                        style = monoStyle(MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp, lineHeight = 20.sp), colors.text),
                        maxLines = if (expanded) Int.MAX_VALUE else folded,
                        overflow = TextOverflow.Ellipsis,
                        onTextLayout = { if (!expanded) onCut(it.hasVisualOverflow) },
                        modifier = Modifier.testTag("approval-command-text"),
                    )
                }
            }
            CopyButton(command, stringResource(R.string.chat_tool_command), Modifier.offset(y = (-13).dp), labelled = false)
        }
    }
}

/**
 * An approval that was answered (README §2 "Settled"): one line on a BORDER r12 row, a MUTED ✓ (×
 * for Rejected), the outcome, then the command in JBM caption, its middle giving way first. No
 * SUCCESS or DANGER for a past answer.
 */
@Composable
private fun ResolvedApproval(request: ApprovalRequest, resolution: String) {
    val label = when (resolution) {
        "once" -> stringResource(R.string.chat_approval_resolved_once)
        "session" -> stringResource(R.string.chat_approval_resolved_session)
        "always" -> stringResource(R.string.chat_approval_resolved_always)
        "deny" -> stringResource(R.string.chat_approval_resolved_deny)
        ApprovalRequest.SETTLED -> stringResource(R.string.chat_prompt_answered_elsewhere)
        else -> stringResource(R.string.chat_prompt_answered_with, resolution)
    }
    ResolvedRow(
        glyph = if (resolution == "deny") R.drawable.ic_mono_x else R.drawable.ic_mono_check,
        label = AnnotatedString(label),
        detail = request.command.takeIf { it.isNotBlank() }?.let { "$ ${it.lineSequence().first()}" },
        modifier = Modifier.testTag("approval-resolved"),
    )
}

// MARK: - Clarify (README §2 Clarify)

/**
 * A question (or a form of up to five) the turn waits on (README §2): ACCENT_LINE hairline, "?",
 * "Hermes needs more information" and how many questions. Each question in reading size; choices
 * as r12 buttons, always ending with "Other…", which opens a field; a multi-select one with a
 * check box inside each button; one without choices with a field. One single-choice question with
 * nothing saved is a quick pick (core rule R11): a tap answers it. Answers the gateway already holds
 * ([ClarifyRequest.locked]) show a lock and the answer in MUTED. Skip answers nothing.
 */
@Composable
internal fun ClarifyCard(request: ClarifyRequest) {
    val resolution = request.resolution
    if (resolution != null) {
        ResolvedClarify(request, resolution)
        return
    }
    val actions = LocalTimelineActions.current
    val answer by actions.promptAnswers.collectAsStateWithLifecycle()
    val state = answer[request.id]
    val enabled = state !is PromptAnswer.Sending && actions.connected
    val form = ClarifyForm(request, actions)
    val answers = form.answers()
    val complete = request.questions.all { !answers[it.qid].isNullOrEmpty() }
    val submit = { if (enabled && complete) actions.onClarify(request, answers) }
    val quickPick = remember(request.questions, request.locked) { clarifyQuickPick(request.questions, request.locked.isNotEmpty()) }
    val colors = AngelosTheme.colors
    PromptCard(colors.accentLine, Modifier.testTag("clarify-card")) {
        val count = request.questions.size
        PromptHeader(
            R.drawable.ic_mono_help, colors.text,
            stringResource(R.string.chat_clarify_title),
            if (quickPick) stringResource(R.string.chat_clarify_quick_pick) else pluralStringResource(R.plurals.chat_clarify_questions, count, count),
        )
        for (question in request.questions) {
            ClarifyQuestionView(request, question, form, enabled, submit) { choice ->
                if (quickPick) actions.onClarify(request, mapOf(question.qid to choice))
            }
        }
        val other = quickPick && OTHER in form.picks(request.questions[0].qid)
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End)) {
            PromptButton(
                stringResource(R.string.chat_clarify_skip), PromptButtonRole.Ghost, enabled,
                onClick = { actions.onClarify(request, null) }, modifier = Modifier.testTag("clarify-skip"),
            )
            if (!quickPick || other) {
                PromptButton(
                    stringResource(R.string.chat_clarify_submit), PromptButtonRole.Primary, enabled && complete,
                    sending = state is PromptAnswer.Sending, onClick = submit, modifier = Modifier.testTag("clarify-submit"),
                )
            }
        }
        PromptStatus(state) { failed -> actions.onClarify(request, failed.answers) }
    }
}

/** One card's picks and typed text, kept by [TimelineActions] under the request and question. */
private class ClarifyForm(private val request: ClarifyRequest, private val actions: TimelineActions) {
    private fun key(qid: String) = "${request.id}\u001F$qid"
    fun picks(qid: String): Set<String> = actions.clarifyPicks[key(qid)].orEmpty()
    fun setPicks(qid: String, picks: Set<String>) { actions.clarifyPicks[key(qid)] = picks }
    fun text(qid: String): String = actions.clarifyTexts[key(qid)].orEmpty()
    fun setText(qid: String, text: String) { actions.clarifyTexts[key(qid)] = text }

    /** The answer to each question that has one: multi-select picks in the gateway's order, joined with ", ". */
    fun answers(): Map<String, String> = buildMap {
        for (question in request.questions) {
            val qid = question.qid
            val value = request.locked[qid] ?: when {
                question.choices.isEmpty() -> text(qid).trim()
                question.multiSelect -> question.choices.filter { it in picks(qid) }.joinToString(", ")
                OTHER in picks(qid) -> text(qid).trim()
                else -> question.choices.firstOrNull { it in picks(qid) }.orEmpty()
            }
            if (value.isNotEmpty()) put(qid, value)
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ClarifyQuestionView(
    request: ClarifyRequest,
    question: ClarifyQuestion,
    form: ClarifyForm,
    enabled: Boolean,
    onDone: () -> Unit,
    onPick: (String) -> Unit,
) {
    val qid = question.qid
    val colors = AngelosTheme.colors
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        SelectionContainer {
            Text(question.question, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.Medium, color = colors.text)
        }
        val locked = request.locked[qid]
        if (locked != null) {
            val saved = stringResource(R.string.chat_clarify_saved)
            Row(
                Modifier.semantics(mergeDescendants = true) { contentDescription = "$saved: $locked" },
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(painterResource(R.drawable.ic_mono_lock), null, Modifier.size(15.dp), tint = colors.muted)
                Text(locked, style = promptTextStyle(), color = colors.muted)
            }
            return@Column
        }
        val picks = form.picks(qid)
        when {
            question.choices.isEmpty() -> AnswerField(form.text(qid), { form.setText(qid, it) }, enabled, onDone, "clarify-text-$qid")
            question.multiSelect -> FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                for (choice in question.choices) {
                    val checked = choice in picks
                    ChoiceButton(
                        choice, checked, enabled, checkbox = true,
                        modifier = Modifier.testTag("clarify-choice-$qid-$choice"),
                    ) { form.setPicks(qid, if (checked) picks - choice else picks + choice) }
                }
            }
            else -> {
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    for (choice in question.choices) {
                        ChoiceButton(choice, choice in picks, enabled, modifier = Modifier.testTag("clarify-choice-$qid-$choice")) {
                            form.setPicks(qid, setOf(choice))
                            onPick(choice)
                        }
                    }
                    ChoiceButton(
                        stringResource(R.string.chat_clarify_other), OTHER in picks, enabled,
                        modifier = Modifier.testTag("clarify-other-$qid"),
                    ) { form.setPicks(qid, setOf(OTHER)) }
                }
                if (OTHER in picks) {
                    AnswerField(form.text(qid), { form.setText(qid, it) }, enabled, onDone, "clarify-text-$qid")
                }
            }
        }
    }
}

/**
 * A choice (README §2): r12, SURFACE on BORDER; picked, SURFACE_ALT with a 1.5 TEXT ring inside.
 * A multi-select choice carries a check box glyph. 40 tall, a finger's 48 with the touch slop.
 */
@Composable
private fun ChoiceButton(
    label: String,
    selected: Boolean,
    enabled: Boolean,
    modifier: Modifier = Modifier,
    checkbox: Boolean = false,
    onClick: () -> Unit,
) {
    val colors = AngelosTheme.colors
    val shape = RoundedCornerShape(12.dp)
    Row(
        modifier
            .heightIn(min = 40.dp)
            .clip(shape)
            .background(if (selected) colors.surfaceAlt else colors.surface)
            .border(if (selected) 1.5.dp else 1.dp, if (selected) colors.text else colors.border, shape)
            .then(
                if (checkbox) {
                    Modifier.toggleable(selected, enabled = enabled, role = Role.Checkbox) { onClick() }
                } else {
                    Modifier.selectable(selected, enabled = enabled, role = Role.RadioButton, onClick = onClick)
                },
            )
            .padding(horizontal = 14.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        if (checkbox) {
            Box(
                Modifier.size(15.dp).border(1.5.dp, if (selected) colors.text else colors.muted, RoundedCornerShape(4.dp)),
                contentAlignment = Alignment.Center,
            ) {
                if (selected) Icon(painterResource(R.drawable.ic_mono_check), null, Modifier.size(11.dp), tint = colors.text)
            }
        }
        Text(label, style = promptTextStyle(), color = if (enabled) colors.text else colors.muted)
    }
}

/** The free answer (README §2): WINDOW fill, BORDER r12, "Your answer". */
@Composable
private fun AnswerField(value: String, onChange: (String) -> Unit, enabled: Boolean, onDone: () -> Unit, tag: String) {
    val colors = AngelosTheme.colors
    OutlinedTextField(
        value = value,
        onValueChange = onChange,
        enabled = enabled,
        textStyle = promptTextStyle(),
        placeholder = { Text(stringResource(R.string.chat_clarify_answer_hint), style = promptTextStyle()) },
        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
        keyboardActions = KeyboardActions(onDone = { onDone() }),
        maxLines = 4,
        shape = RoundedCornerShape(12.dp),
        colors = OutlinedTextFieldDefaults.colors(
            focusedContainerColor = colors.window,
            unfocusedContainerColor = colors.window,
            disabledContainerColor = colors.window,
            focusedBorderColor = colors.accentLine,
            unfocusedBorderColor = colors.border,
            focusedPlaceholderColor = colors.muted,
            unfocusedPlaceholderColor = colors.muted,
            cursorColor = colors.text,
        ),
        modifier = Modifier.fillMaxWidth().testTag(tag),
    )
}

@Composable
private fun ResolvedClarify(request: ClarifyRequest, resolution: ClarifyRequest.Resolution) {
    val label = when (resolution) {
        is ClarifyRequest.Resolution.Submitted -> {
            val summary = request.questions.mapNotNull { resolution.answers[it.qid] }.joinToString("; ")
            if (summary.isEmpty()) {
                AnnotatedString(stringResource(R.string.chat_clarify_answered))
            } else {
                // "Answered: **Channel 1**": the answer in SemiBold.
                val words = stringResource(R.string.chat_prompt_answered_with, summary)
                val at = words.lastIndexOf(summary)
                buildAnnotatedString {
                    append(words)
                    if (at >= 0) addStyle(SpanStyle(fontWeight = FontWeight.SemiBold), at, at + summary.length)
                }
            }
        }
        ClarifyRequest.Resolution.Cancelled -> AnnotatedString(stringResource(R.string.chat_clarify_skipped))
        ClarifyRequest.Resolution.Settled -> AnnotatedString(stringResource(R.string.chat_prompt_answered_elsewhere))
    }
    ResolvedRow(
        glyph = if (resolution == ClarifyRequest.Resolution.Cancelled) R.drawable.ic_mono_x else R.drawable.ic_mono_check,
        label = label,
        detail = null,
        modifier = Modifier.testTag("clarify-resolved"),
    )
}

// MARK: - Sudo password and secrets (README §2)

/**
 * The sudo / secret prompt in the thread (README §2): a card like a question's with a lock, "Sudo
 * password required" / "Credential required", one line on where it goes, the command, then Skip and
 * Enter password… / Enter credential…, which opens the secure dialog (its own `FLAG_SECURE` surface).
 * Hiding the dialog leaves this card and the pending bar.
 */
@Composable
internal fun SecurePromptCard(request: SecureInputRequest, hidden: Boolean, onEnter: () -> Unit, onSkip: () -> Unit) {
    val colors = AngelosTheme.colors
    val actions = LocalTimelineActions.current
    val sudo = request.kind is SecureInputRequest.Kind.Sudo
    PromptCard(colors.accentLine, Modifier.testTag("secure-prompt-card")) {
        PromptHeader(
            R.drawable.ic_mono_lock, colors.text,
            stringResource(if (sudo) R.string.chat_secure_card_sudo_title else R.string.chat_secure_card_secret_title),
            stringResource(if (sudo) R.string.chat_secure_sudo_where else R.string.chat_secure_secret_where),
        )
        // What it is for, in a box like an approval's command: the command (sudo) or the variable it fills.
        val subject = when (val kind = request.kind) {
            is SecureInputRequest.Kind.Sudo -> request.command?.takeIf { it.isNotEmpty() }?.let { "$ $it" }
            is SecureInputRequest.Kind.Secret -> kind.envVar.takeIf { it.isNotBlank() }
        }
        if (subject != null) {
            CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr) {
                Text(
                    (if (sudo) rememberHighlight(subject, "sh") else null) ?: AnnotatedString(subject),
                    Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.surfaceAlt)
                        .padding(horizontal = 12.dp, vertical = 9.dp),
                    style = monoStyle(MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp, lineHeight = 20.sp), colors.text),
                    maxLines = 4,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End)) {
            PromptButton(
                stringResource(R.string.chat_secure_skip), PromptButtonRole.Ghost, actions.connected,
                onClick = onSkip, modifier = Modifier.testTag("secure-prompt-skip"),
            )
            PromptButton(
                stringResource(if (sudo) R.string.chat_secure_enter_password else R.string.chat_secure_enter_credential),
                PromptButtonRole.Primary, enabled = true,
                onClick = onEnter, modifier = Modifier.testTag("secure-prompt-enter"),
            )
        }
    }
}

// MARK: - Shared parts

@Composable
private fun promptTextStyle() = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Normal, lineHeight = 21.sp)

/** The card a turn waits on (README §2): SURFACE r15 on a [border] hairline, 14 in, its parts 12 apart. */
@Composable
private fun PromptCard(border: Color, modifier: Modifier, content: @Composable ColumnScope.() -> Unit) {
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(MonoTokens.TOOL_CARD_RADIUS.dp),
        color = AngelosTheme.colors.surface,
        border = BorderStroke(1.dp, border),
    ) {
        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(12.dp), content = content)
    }
}

/** An 18 glyph in [tint], the title in SemiBold and one MUTED caption line under it. */
@Composable
private fun PromptHeader(glyph: Int, tint: Color, title: String, subtitle: String) {
    val colors = AngelosTheme.colors
    Row(
        Modifier.semantics(mergeDescendants = true) {},
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Icon(painterResource(glyph), null, Modifier.padding(top = 1.dp).size(18.dp), tint = tint)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
            Text(
                title,
                style = MaterialTheme.typography.labelLarge.copy(fontSize = 14.5.sp, fontWeight = FontWeight.SemiBold),
                color = colors.text,
                modifier = Modifier.semantics { heading() },
            )
            Text(subtitle, style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal), color = colors.muted)
        }
    }
}

private enum class PromptButtonRole { Primary, Secondary, Destructive, Ghost }

/**
 * A card's button (README §2): a 40-high pill. Primary on ACCENT, the quieter ones on SURFACE_ALT,
 * Reject in DANGER words with no fill, Skip in MUTED words. Pressed, a 14 ring turns in it until
 * the answer settles.
 */
@Composable
private fun PromptButton(
    label: String,
    role: PromptButtonRole,
    enabled: Boolean,
    modifier: Modifier = Modifier,
    sending: Boolean = false,
    onClick: () -> Unit,
) {
    val colors = AngelosTheme.colors
    val (fill, ink) = when (role) {
        PromptButtonRole.Primary -> colors.accent to colors.onAccent
        PromptButtonRole.Secondary -> colors.surfaceAlt to colors.text
        PromptButtonRole.Destructive -> Color.Transparent to colors.danger
        PromptButtonRole.Ghost -> Color.Transparent to colors.muted
    }
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = CircleShape,
        color = fill,
        contentColor = ink,
        modifier = modifier.heightIn(min = 40.dp).graphicsLayer { alpha = if (enabled) 1f else 0.45f },
    ) {
        Row(
            Modifier.padding(horizontal = if (role == PromptButtonRole.Primary || role == PromptButtonRole.Secondary) 16.dp else 10.dp),
            horizontalArrangement = Arrangement.spacedBy(7.dp, Alignment.CenterHorizontally),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (sending) BusyRing(size = 14.dp, color = ink)
            Text(
                label,
                Modifier.padding(vertical = 10.dp),
                style = MaterialTheme.typography.labelLarge,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/** "Sending your answer…" while one is on its way; a failure with Retry, which sends it again as it was. */
@Composable
private fun PromptStatus(state: PromptAnswer?, onRetry: (PromptAnswer.Failed) -> Unit) {
    val colors = AngelosTheme.colors
    when (state) {
        is PromptAnswer.Sending -> Row(
            Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            BusyRing(size = 14.dp)
            Text(stringResource(R.string.chat_prompt_sending), style = MaterialTheme.typography.labelMedium, color = colors.muted)
        }
        is PromptAnswer.Failed -> Row(
            Modifier.fillMaxWidth().testTag("prompt-failed"),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                stringResource(R.string.chat_prompt_failed, state.message),
                Modifier.weight(1f).semantics { liveRegion = LiveRegionMode.Polite },
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal),
                color = colors.danger,
            )
            TextButton(onClick = { onRetry(state) }, modifier = Modifier.testTag("prompt-retry")) {
                Text(stringResource(R.string.chat_retry), color = colors.text)
            }
        }
        null -> Unit
    }
}

/**
 * A prompt that was answered (README §2 "Settled"): one line on a BORDER r12 row: a MUTED glyph,
 * the outcome, and what it was about in JBM caption, its middle giving way first.
 */
@Composable
private fun ResolvedRow(glyph: Int, label: AnnotatedString, detail: String?, modifier: Modifier) {
    val colors = AngelosTheme.colors
    Row(
        modifier
            .fillMaxWidth()
            .border(1.dp, colors.border, RoundedCornerShape(12.dp))
            .semantics(mergeDescendants = true) {}
            .heightIn(min = 36.dp)
            .padding(horizontal = 12.dp, vertical = 7.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(painterResource(glyph), null, Modifier.size(14.dp), tint = colors.muted)
        Text(label, style = promptTextStyle(), color = colors.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (detail != null) {
            // A command reads left to right in any locale; its middle gives way first.
            CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr) {
                Text(
                    detail, Modifier.weight(1f),
                    style = monoStyle(MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal)),
                    color = colors.muted,
                    maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                )
            }
        }
    }
}
