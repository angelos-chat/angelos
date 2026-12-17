package tech.route.angelos.android.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowForward
import androidx.compose.material.icons.automirrored.filled.List
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.toggleableState
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ModelOptions
import tech.route.angelos.android.core.PendingSubmission
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.UsageInfo
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.APPROVAL_MODES
import tech.route.angelos.android.model.ApprovalModeChange
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.ChatSession
import tech.route.angelos.android.model.ContextGauge
import tech.route.angelos.android.model.ModelConfirmation
import tech.route.angelos.android.model.ModelPickerState
import tech.route.angelos.android.model.REASONING_LEVELS
import tech.route.angelos.android.model.approvalModeOf
import tech.route.angelos.android.model.chooseApprovalMode
import tech.route.angelos.android.model.chooseFast
import tech.route.angelos.android.model.chooseModel
import tech.route.angelos.android.model.chooseNewChatProfile
import tech.route.angelos.android.model.chooseReasoning
import tech.route.angelos.android.model.confirmApprovalMode
import tech.route.angelos.android.model.confirmModelSwitch
import tech.route.angelos.android.model.contextGauge
import tech.route.angelos.android.model.dismissApprovalModeConfirmation
import tech.route.angelos.android.model.dismissModelConfirmation
import tech.route.angelos.android.model.dismissModelPicker
import tech.route.angelos.android.model.hiddenNousModelCount
import tech.route.angelos.android.model.hidesCurrent
import tech.route.angelos.android.model.matching
import tech.route.angelos.android.model.newChatProfiles
import tech.route.angelos.android.model.openModelPicker

// The composer's pills, their sheets and the queue (macOS `PromptInputBar.swift`, `QueuePanel`).

/** The model's name; [fallback] until the gateway names one. */
internal fun modelPillText(model: String?, fallback: String): String = model?.takeIf { it.isNotBlank() } ?: fallback

@Composable
internal fun effortLabel(level: String): String = when (level) {
    "none" -> stringResource(R.string.chat_effort_none)
    "minimal" -> stringResource(R.string.chat_effort_minimal)
    "low" -> stringResource(R.string.chat_effort_low)
    "medium" -> stringResource(R.string.chat_effort_medium)
    "high" -> stringResource(R.string.chat_effort_high)
    "xhigh" -> stringResource(R.string.chat_effort_xhigh)
    "max" -> stringResource(R.string.chat_effort_max)
    else -> level
}

/** `ApprovalModePill.modes`' labels; a mode this app does not know shows as the gateway names it. */
@Composable
internal fun approvalModeLabel(mode: String): String = when (mode) {
    "manual" -> stringResource(R.string.chat_approval_manual)
    "smart" -> stringResource(R.string.chat_approval_smart)
    "off" -> stringResource(R.string.chat_approval_off)
    else -> mode
}

/**
 * The pills of the one-to-one composer, in macOS's order: a new chat's profile (a menu until the
 * first message, then gone: the chat keeps it), the model (the picker), the reasoning effort with
 * fast mode (a menu), and the approval mode ("Never ask" in the error colours). A group room has
 * none (macOS `GroupComposer`).
 */
@Composable
internal fun ComposerPills(
    chat: ChatController,
    session: ChatSession,
    info: SessionInfoUpdate,
    newChat: Boolean,
    profileLocked: Boolean,
    enabled: Boolean,
    /** The model, effort and approval pills: on while new messages load too, a pick then being held (§3o.C). */
    picksEnabled: Boolean = enabled,
    /** The session's token counts, for the context chip; the chip shows only with [onOpenContext]. */
    usage: UsageInfo? = null,
    onOpenContext: (() -> Unit)? = null,
) {
    if (newChat) ProfilePill(chat, session, enabled = enabled && !profileLocked)
    val model = modelPillText(info.model, stringResource(R.string.chat_pill_model))
    ComposerPill(
        text = model,
        icon = ImageVector.vectorResource(R.drawable.ic_chat_model),
        description = stringResource(R.string.chat_pill_model_description, model),
        enabled = picksEnabled,
        tag = "pill-model",
        onClick = { chat.openModelPicker(session) },
    )
    EffortPill(chat, session, info, picksEnabled)
    ApprovalModePill(chat, session, approvalModeOf(info), picksEnabled)
    // Last, so it never pushes the model or the approval mode off a narrow row.
    if (onOpenContext != null) ContextPill(contextGauge(usage, info), enabled, onOpenContext)
}

/** `12.3k / 200k` (macOS `ContextGauge`); just "Context" until the session reports its tokens. */
@Composable
private fun ContextPill(gauge: ContextGauge?, enabled: Boolean, onClick: () -> Unit) {
    val total = gauge?.totalText
    val text = when {
        gauge == null -> stringResource(R.string.chat_context)
        total != null -> stringResource(R.string.chat_context_chip_figures, gauge.usedText, total)
        else -> stringResource(R.string.chat_context_chip_tokens, gauge.usedText)
    }
    val description = when {
        gauge == null -> stringResource(R.string.chat_context_chip_description_unknown)
        total != null -> stringResource(R.string.chat_context_chip_description, gauge.usedText, total)
        else -> stringResource(R.string.chat_context_chip_description_unbounded, gauge.usedText)
    }
    ComposerPill(
        text = text,
        icon = ImageVector.vectorResource(R.drawable.ic_chat_context),
        description = description,
        enabled = enabled,
        tag = "pill-context",
        onClick = onClick,
        dropdown = false,
        figures = gauge != null,
    )
}

@Composable
private fun ProfilePill(chat: ChatController, session: ChatSession, enabled: Boolean) {
    val recent by chat.recent.collectAsStateWithLifecycle()
    val profiles = remember(recent, session.ref.gatewayId) { chat.newChatProfiles(session.ref.gatewayId) }
    val current = profiles.firstOrNull { it.name == session.profile }
    val name = if (session.profile == "default") "Hermes" else current?.displayName ?: session.profile
    var open by remember { mutableStateOf(false) }
    Box {
        ComposerPill(
            text = name,
            icon = Icons.Filled.Person,
            description = stringResource(R.string.chat_pill_profile_description, name),
            enabled = enabled,
            tag = "pill-profile",
            onClick = { open = true },
        )
        DropdownMenu(expanded = open && enabled, onDismissRequest = { open = false }) {
            for (profile in profiles) {
                val chosen = profile.name == session.profile
                DropdownMenuItem(
                    text = { Text(if (profile.name == "default") "Hermes" else profile.displayName ?: profile.name) },
                    leadingIcon = { CheckSlot(chosen) },
                    modifier = Modifier.semantics { selected = chosen },
                    onClick = {
                        open = false
                        chat.chooseNewChatProfile(session, profile.name)
                    },
                )
            }
        }
    }
}

@Composable
private fun ApprovalModePill(chat: ChatController, session: ChatSession, mode: String, enabled: Boolean) {
    var open by remember { mutableStateOf(false) }
    val label = approvalModeLabel(mode)
    Box {
        ComposerPill(
            text = label,
            icon = if (mode == "off") Icons.Filled.Warning else Icons.Filled.Lock,
            description = stringResource(R.string.chat_pill_approval_description, label),
            enabled = enabled,
            tag = "pill-approval",
            warning = mode == "off",
            onClick = { open = true },
        )
        DropdownMenu(expanded = open && enabled, onDismissRequest = { open = false }) {
            for (choice in APPROVAL_MODES) {
                val chosen = choice == mode
                DropdownMenuItem(
                    text = {
                        Text(
                            approvalModeLabel(choice),
                            color = if (choice == "off") MaterialTheme.colorScheme.error else Color.Unspecified,
                        )
                    },
                    leadingIcon = { CheckSlot(chosen) },
                    modifier = Modifier.semantics { selected = chosen }.testTag("approval-$choice"),
                    onClick = {
                        open = false
                        chat.chooseApprovalMode(session, choice)
                    },
                )
            }
        }
    }
}

/** Reasoning effort, then fast mode: a menu beside the model (macOS and iOS `EffortPill`). A level closes it; fast mode turns in place. */
@Composable
private fun EffortPill(chat: ChatController, session: ChatSession, info: SessionInfoUpdate, enabled: Boolean) {
    var open by remember { mutableStateOf(false) }
    val effort = info.reasoningEffort?.takeIf { it.isNotBlank() }
    val fast = info.fast == true
    val label = effort?.let { effortLabel(it) } ?: stringResource(R.string.chat_pill_effort)
    Box {
        ComposerPill(
            text = label,
            icon = ImageVector.vectorResource(if (fast) R.drawable.ic_chat_fast else R.drawable.ic_chat_effort),
            description = stringResource(R.string.chat_pill_effort_description, label),
            state = if (fast) stringResource(R.string.chat_pill_fast) else null,
            enabled = enabled,
            tag = "pill-effort",
            onClick = { open = true },
        )
        DropdownMenu(expanded = open && enabled, onDismissRequest = { open = false }, modifier = Modifier.testTag("effort-menu")) {
            Text(
                stringResource(R.string.chat_model_reasoning),
                style = MaterialTheme.typography.labelLarge,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp).semantics { heading() },
            )
            for (level in REASONING_LEVELS) {
                val chosen = level == effort
                DropdownMenuItem(
                    text = { Text(effortLabel(level)) },
                    leadingIcon = { CheckSlot(chosen) },
                    modifier = Modifier.semantics { selected = chosen }.testTag("effort-$level"),
                    onClick = {
                        open = false
                        chat.chooseReasoning(session, level)
                    },
                )
            }
            HorizontalDivider()
            DropdownMenuItem(
                text = {
                    Column {
                        Text(stringResource(R.string.chat_model_fast))
                        Text(
                            stringResource(R.string.chat_model_fast_detail),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                },
                trailingIcon = { Switch(checked = fast, onCheckedChange = null) },
                modifier = Modifier
                    .widthIn(max = 280.dp)
                    .semantics { toggleableState = ToggleableState(fast) }
                    .testTag("fast-mode"),
                onClick = { chat.chooseFast(session, !fast) },
            )
        }
    }
}

@Composable
private fun CheckSlot(checked: Boolean) {
    if (checked) Icon(Icons.Filled.Check, contentDescription = null) else Spacer(Modifier.size(24.dp))
}

/** A pill: an assist chip with a 48dp touch target, its label cut short rather than wrapped. */
@Composable
private fun ComposerPill(
    text: String,
    icon: ImageVector,
    description: String,
    enabled: Boolean,
    tag: String,
    onClick: () -> Unit,
    warning: Boolean = false,
    state: String? = null,
    /** No menu opens from it, so no drop-down arrow. */
    dropdown: Boolean = true,
    /** Figures, not words: they read left to right in a right-to-left layout too. */
    figures: Boolean = false,
) {
    val colors = MaterialTheme.colorScheme
    AssistChip(
        onClick = onClick,
        enabled = enabled,
        label = {
            Text(
                text,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.widthIn(max = 180.dp),
                style = if (figures) LocalTextStyle.current.copy(textDirection = TextDirection.Ltr) else LocalTextStyle.current,
            )
        },
        leadingIcon = { Icon(icon, contentDescription = null, modifier = Modifier.size(AssistChipDefaults.IconSize)) },
        trailingIcon = if (dropdown) {
            { Icon(Icons.Filled.ArrowDropDown, contentDescription = null, modifier = Modifier.size(AssistChipDefaults.IconSize)) }
        } else {
            null
        },
        colors = if (warning) {
            AssistChipDefaults.assistChipColors(
                containerColor = colors.errorContainer,
                labelColor = colors.onErrorContainer,
                leadingIconContentColor = colors.onErrorContainer,
                trailingIconContentColor = colors.onErrorContainer,
            )
        } else {
            AssistChipDefaults.assistChipColors()
        },
        border = if (warning && enabled) BorderStroke(1.dp, colors.error) else AssistChipDefaults.assistChipBorder(enabled),
        modifier = Modifier
            .minimumInteractiveComponentSize()
            .semantics {
                contentDescription = description
                if (state != null) stateDescription = state
            }
            .testTag(tag),
    )
}

// MARK: - Model picker (`ModelPickerView`)

/**
 * The model picker: a bottom sheet on a phone, a popup over the chat on a tablet. Models are
 * grouped by provider with a search; a provider not signed in lists its models dimmed. A failure
 * to list or to change shows on it. Reasoning effort and fast mode have their own pill.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ModelPickerHost(
    chat: ChatController,
    session: ChatSession,
    picker: ModelPickerState,
    info: SessionInfoUpdate,
    compact: Boolean,
) {
    val options by chat.modelOptions.collectAsStateWithLifecycle()
    val gatewayOptions = options[session.ref.gatewayId]
    if (compact) {
        ModalBottomSheet(
            onDismissRequest = chat::dismissModelPicker,
            sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
            modifier = Modifier.testTag("model-picker"),
            scrimColor = AngelosTheme.colors.scrim,
        ) {
            ModelPickerContent(chat, session, picker, gatewayOptions, info)
        }
    } else {
        AngelosDialog(onDismissRequest = chat::dismissModelPicker) {
            Surface(
                shape = MaterialTheme.shapes.extraLarge,
                tonalElevation = 6.dp,
                modifier = Modifier.widthIn(max = 420.dp).testTag("model-picker"),
            ) {
                Column(Modifier.padding(top = 20.dp)) { ModelPickerContent(chat, session, picker, gatewayOptions, info) }
            }
        }
    }
}

@Composable
private fun ModelPickerContent(
    chat: ChatController,
    session: ChatSession,
    picker: ModelPickerState,
    options: ModelOptions?,
    info: SessionInfoUpdate,
) {
    var query by rememberSaveable(picker.ref) { mutableStateOf("") }
    val current = info.model ?: options?.model
    val colors = MaterialTheme.colorScheme
    // A device-local choice: it only leaves a provider out of this list, never changes the chat's model.
    val hideNous by chat.hideNousModels.collectAsStateWithLifecycle()
    // It scrolls as a whole when large text or a landscape phone leaves too little height; the
    // model list scrolls within its own bound.
    Column(
        Modifier.fillMaxWidth().imePadding().verticalScroll(rememberScrollState())
            .padding(start = 16.dp, end = 16.dp, bottom = 16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            stringResource(R.string.chat_model_picker_title),
            style = MaterialTheme.typography.titleLarge,
            modifier = Modifier.semantics { heading() },
        )
        OutlinedTextField(
            value = query,
            onValueChange = { query = it },
            singleLine = true,
            placeholder = { Text(stringResource(R.string.chat_model_search)) },
            leadingIcon = { Icon(Icons.Filled.Search, contentDescription = null) },
            modifier = Modifier.fillMaxWidth().testTag("model-search"),
        )
        if (picker.loading || picker.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        picker.loadError?.let {
            Text(
                stringResource(R.string.chat_model_load_failed, it),
                color = colors.error,
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            )
        }
        if (options != null) {
            val groups = remember(options, query, hideNous) { options.matching(query.trim(), hideNous) }
            // The chat's own model is hidden with its provider: the list says so rather than showing no check.
            if (current != null && options.hidesCurrent(info, hideNous)) {
                Text(
                    stringResource(R.string.chat_model_current_hidden, current),
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.onSurfaceVariant,
                    modifier = Modifier.testTag("model-current-hidden"),
                )
            }
            if (groups.isEmpty()) {
                if (hideNous && query.isBlank() && options.hiddenNousModelCount() > 0) {
                    // Nothing else is offered: say why, and give the way back without a trip to Settings.
                    Column(Modifier.fillMaxWidth().testTag("model-all-hidden"), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(stringResource(R.string.chat_model_all_hidden), color = colors.onSurfaceVariant)
                        TextButton(onClick = { chat.setHideNousModels(false) }, modifier = Modifier.testTag("model-show-nous")) {
                            Text(stringResource(R.string.chat_model_show_nous))
                        }
                    }
                } else {
                    Text(stringResource(R.string.chat_model_none), color = colors.onSurfaceVariant)
                }
            } else {
                val locked = stringResource(R.string.chat_model_provider_locked)
                val currentLabel = stringResource(R.string.chat_model_current)
                LazyColumn(Modifier.fillMaxWidth().heightIn(max = 280.dp).testTag("model-list")) {
                    for ((provider, models) in groups) {
                        item(key = "provider/${provider.slug}") {
                            Column(Modifier.padding(top = 8.dp, bottom = 2.dp)) {
                                Text(
                                    provider.name.ifBlank { provider.slug },
                                    style = MaterialTheme.typography.labelLarge,
                                    color = colors.onSurfaceVariant,
                                    modifier = Modifier.semantics { heading() },
                                )
                                provider.warning?.let {
                                    Text(it, style = MaterialTheme.typography.bodySmall, color = colors.tertiary)
                                }
                            }
                        }
                        items(models, key = { "model/${provider.slug}/$it" }) { name ->
                            val usable = provider.authenticated != false && !picker.busy
                            val chosen = name == current
                            Row(
                                Modifier
                                    .fillMaxWidth()
                                    .heightIn(min = 48.dp)
                                    .clickable(enabled = usable, role = Role.Button) { chat.chooseModel(session, name, provider.slug) }
                                    .semantics {
                                        selected = chosen
                                        when {
                                            chosen -> stateDescription = currentLabel
                                            provider.authenticated == false -> stateDescription = locked
                                        }
                                    }
                                    .padding(horizontal = 8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(
                                    name,
                                    modifier = Modifier.weight(1f),
                                    color = if (provider.authenticated == false) colors.onSurface.copy(alpha = 0.38f) else colors.onSurface,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                if (chosen) Icon(Icons.Filled.Check, contentDescription = null, tint = colors.primary)
                            }
                        }
                    }
                }
            }
        }
        picker.error?.let {
            Text(
                it,
                color = colors.error,
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }.testTag("model-picker-error"),
            )
        }
    }
}

// MARK: - Confirmations

/** Enter never confirms these: the yes is a tap (`ConfirmActionDialog`'s rule for risky actions). */
private val enterDoesNotConfirm = Modifier.onPreviewKeyEvent { it.key == Key.Enter || it.key == Key.NumPadEnter }

/** The guarded-model alert (`ContentView`'s `modelConfirmation` alert). Cancel sends nothing. */
@Composable
internal fun ModelConfirmationDialog(confirmation: ModelConfirmation, chat: ChatController) {
    ModelSwitchNoticeDialog(
        message = confirmation.message,
        targetModel = confirmation.model,
        modifier = enterDoesNotConfirm.testTag("model-confirmation"),
        onDismiss = chat::dismissModelConfirmation,
        onConfirm = {
            chat.dismissModelConfirmation()
            chat.confirmModelSwitch(confirmation)
        },
    )
}

/** "Never ask" lets every command run unasked: a yes first, in the error colours. */
@Composable
internal fun ApprovalOffDialog(change: ApprovalModeChange, chat: ChatController) {
    val colors = MaterialTheme.colorScheme
    AngelosAlertDialog(
        onDismissRequest = chat::dismissApprovalModeConfirmation,
        modifier = enterDoesNotConfirm.testTag("approval-off-confirmation"),
        icon = { Icon(Icons.Filled.Warning, contentDescription = null, tint = colors.error) },
        title = { Text(stringResource(R.string.chat_approval_off_title)) },
        text = { Text(stringResource(R.string.chat_approval_off_message)) },
        confirmButton = {
            Button(
                onClick = {
                    chat.dismissApprovalModeConfirmation()
                    chat.confirmApprovalMode(change)
                },
                colors = ButtonDefaults.buttonColors(containerColor = colors.error, contentColor = colors.onError),
            ) { Text(stringResource(R.string.chat_approval_off_confirm)) }
        },
        dismissButton = {
            TextButton(onClick = chat::dismissApprovalModeConfirmation) { Text(stringResource(R.string.chat_cancel)) }
        },
    )
}

// MARK: - The queue (`QueuePanel`)

/**
 * The queue over the composer while prompts wait behind the turn (README §2 "Over the composer"): a
 * card like the to-dos, a tray glyph, "1 queued", the first prompt in MUTED and a chevron; it opens
 * [ComposerQueueSheet].
 */
@Composable
internal fun ComposerQueueBar(queued: List<PendingSubmission>, onOpen: () -> Unit) {
    if (queued.isEmpty()) return
    val colors = AngelosTheme.colors
    ComposerStackCard(
        modifier = Modifier.testTag("composer-queue-bar"),
        onClick = onOpen,
        header = {
            Icon(painterResource(R.drawable.ic_mono_tray), contentDescription = null, Modifier.size(16.dp), tint = colors.muted)
            Text(
                pluralStringResource(R.plurals.chat_queue_count, queued.size, queued.size),
                style = MaterialTheme.typography.labelLarge.copy(fontFeatureSettings = "tnum"),
                color = colors.text,
                maxLines = 1,
            )
            Text(
                queued.first().text,
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Normal),
                color = colors.muted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Chevron(expanded = false, size = 18.dp, tint = colors.faint)
        },
    )
}

/** The queued prompts, in the order they run: each can be edited, steered in now, or removed. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ComposerQueueSheet(
    queued: List<PendingSubmission>,
    onDismiss: () -> Unit,
    onSteer: (String) -> Unit,
    onEdit: (String, String) -> Unit,
    onRemove: (String) -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        modifier = Modifier.testTag("composer-queue-sheet"),
        scrimColor = AngelosTheme.colors.scrim,
    ) {
        Column(
            Modifier.fillMaxWidth().imePadding().padding(start = 16.dp, end = 8.dp, bottom = 16.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(
                stringResource(R.string.chat_queue_title),
                style = MaterialTheme.typography.titleLarge,
                modifier = Modifier.semantics { heading() },
            )
            Text(
                stringResource(R.string.chat_queue_subtitle),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            LazyColumn(Modifier.fillMaxWidth().heightIn(max = 420.dp)) {
                items(queued, key = { it.admissionId }) { row -> QueueRow(row, onSteer, onEdit, onRemove) }
            }
        }
    }
}

@Composable
private fun QueueRow(
    row: PendingSubmission,
    onSteer: (String) -> Unit,
    onEdit: (String, String) -> Unit,
    onRemove: (String) -> Unit,
) {
    var editing by rememberSaveable(row.admissionId) { mutableStateOf(false) }
    var text by rememberSaveable(row.admissionId) { mutableStateOf(row.text) }
    val short = row.text.take(60)
    if (editing) {
        Column(Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
            OutlinedTextField(
                value = text,
                onValueChange = { text = it },
                label = { Text(stringResource(R.string.chat_queue_prompt)) },
                maxLines = 6,
                modifier = Modifier.fillMaxWidth().padding(end = 8.dp).testTag("queue-edit-${row.admissionId}"),
            )
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                TextButton(onClick = { editing = false }) { Text(stringResource(R.string.chat_cancel)) }
                TextButton(
                    onClick = {
                        editing = false
                        onEdit(row.admissionId, text)
                    },
                    enabled = text.isNotBlank(),
                ) { Text(stringResource(R.string.chat_queue_save)) }
            }
        }
    } else {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 48.dp).testTag("queue-row-${row.admissionId}"),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(row.text, modifier = Modifier.weight(1f), maxLines = 3, overflow = TextOverflow.Ellipsis)
            if ("replace" in row.controls) {
                IconButton(onClick = {
                    text = row.text
                    editing = true
                }) { Icon(Icons.Filled.Edit, contentDescription = stringResource(R.string.chat_queue_edit, short)) }
            }
            if ("steer" in row.controls) {
                IconButton(onClick = { onSteer(row.admissionId) }) {
                    Icon(Icons.AutoMirrored.Filled.ArrowForward, contentDescription = stringResource(R.string.chat_queue_steer, short))
                }
            }
            IconButton(onClick = { onRemove(row.admissionId) }) {
                Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.chat_queue_remove, short))
            }
        }
    }
}
