package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.WebhookRoute
import tech.route.angelos.android.designsystem.NavigationLayout
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.currentNavigationLayout
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.SettingsWebhooksState
import tech.route.angelos.android.model.WebhookCreateDraft
import tech.route.angelos.android.model.WebhookCreatedSecret
import tech.route.angelos.android.platform.SecretAlertDialog
import tech.route.angelos.android.platform.SecretDialog
import tech.route.angelos.android.platform.copySensitiveToClipboard
import tech.route.angelos.android.platform.copyToClipboard

/** Test tag on the New Webhook form's dialog. */
internal const val WEBHOOK_FORM_TAG = "settings-webhook-form"

/** Test tag on the dialog that shows a new webhook's signing secret once. */
internal const val WEBHOOK_SECRET_TAG = "settings-webhook-secret"

/**
 * Settings ▸ Webhooks (`AdminWebhooksView`): signed routes other services call to start the agent.
 * The list, then a route over it ([tech.route.angelos.android.model.SettingsShellState.detail]). A
 * new route's signing secret shows once, right after it is made; deleting one asks first. The
 * page is under `FLAG_SECURE` (the core's `holds_secrets`), and so is the secret's dialog.
 */
@Composable
internal fun SettingsWebhooksPane(model: AppModel, modifier: Modifier = Modifier) {
    val settings = model.settings
    val webhooks = settings.webhooks
    val state by webhooks.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    LaunchedEffect(shell.scope) { webhooks.load() }

    state.pendingDeleteName?.let { name ->
        ConfirmDialog(
            title = stringResource(R.string.settings_webhooks_delete_title, name),
            message = stringResource(R.string.settings_webhooks_delete_message),
            confirmLabel = stringResource(R.string.settings_webhooks_delete_confirm),
            onConfirm = {
                webhooks.cancelDelete()
                webhooks.launchConfirmDelete(name)
            },
            onDismiss = webhooks::cancelDelete,
        )
    }
    if (state.isCreateFormPresented) WebhookCreateDialog(model, state)
    state.createdSecret?.let { WebhookSecretDialog(it, webhooks::dismissCreatedSecret) }

    Column(modifier) {
        SettingsScopeHeader(state.busy || state.webhooks?.isLoading == true) { webhooks.launchLoad(force = true) }
        if (settings.scopeOptions.isEmpty()) {
            NoConnectedGateway(stringResource(R.string.settings_page_webhooks))
            return@Column
        }
        val route = shell.detail?.let { name -> state.webhooks?.value?.subscriptions?.firstOrNull { it.name == name } }
        MonoPage(Modifier.fillMaxSize()) {
            if (route != null) {
                WebhookDetail(model, route, state)
            } else {
                WebhookList(model, state)
            }
        }
    }
}

@Composable
private fun ColumnScope.WebhookList(model: AppModel, state: SettingsWebhooksState) {
    val webhooks = model.settings.webhooks
    MonoBanner(state.error, state.notice)
    val loaded = state.webhooks?.value
    if (loaded == null) {
        MonoGroup { MonoLoadRow(state.webhooks?.error) { webhooks.launchLoad(force = true) } }
        return
    }
    if (!loaded.enabled) {
        MonoGroup(note = stringResource(R.string.settings_webhooks_off_note)) {
            MonoActionRow(
                stringResource(if (state.busy) R.string.settings_webhooks_turning_on else R.string.settings_webhooks_turn_on),
                onClick = { webhooks.launchEnable() },
                enabled = !state.busy,
                modifier = Modifier.testTag("settings-webhooks-enable"),
            )
        }
    }
    MonoGroup {
        loaded.subscriptions.forEachIndexed { index, route ->
            if (index > 0) MonoDivider()
            MonoRow(
                title = route.name,
                subtitle = when {
                    !route.enabled -> stringResource(R.string.settings_value_off)
                    route.description.isEmpty() -> stringResource(R.string.settings_value_on)
                    else -> route.description
                },
                chevron = true,
                onClick = { model.settings.openDetail(route.name) },
                modifier = Modifier.testTag(settingsItemTag(route.name)),
            )
        }
        if (loaded.subscriptions.isEmpty()) MonoTextRow(stringResource(R.string.settings_webhooks_empty), muted = true)
        MonoDivider()
        MonoActionRow(
            stringResource(R.string.settings_webhooks_new),
            onClick = webhooks::presentCreateForm,
            icon = Icons.Filled.Add,
            enabled = loaded.enabled && !state.busy,
            modifier = Modifier.testTag("settings-webhooks-new"),
        )
    }
}

/** The open route: on or off, its address, what starts it and where the result goes; Delete. */
@Composable
private fun ColumnScope.WebhookDetail(model: AppModel, route: WebhookRoute, state: SettingsWebhooksState) {
    val settings = model.settings
    val webhooks = settings.webhooks
    val context = LocalContext.current
    if (currentNavigationLayout() != NavigationLayout.BottomBar) {
        MonoBackRow(stringResource(R.string.settings_page_webhooks), settings::closeDetail)
    }
    Text(
        route.name,
        style = MaterialTheme.typography.titleLarge,
        color = AngelosTheme.colors.text,
        modifier = Modifier.padding(horizontal = 6.dp).testTag(SETTINGS_DETAIL_TAG),
    )
    MonoBanner(state.error, state.notice)
    MonoGroup {
        MonoSwitchRow(
            title = stringResource(R.string.settings_value_on),
            checked = route.enabled,
            onCheckedChange = { webhooks.launchSetEnabled(route.name, it) },
            enabled = !state.busy,
            modifier = Modifier.testTag("settings-webhook-enabled"),
        )
        if (route.description.isNotEmpty()) {
            MonoDivider()
            MonoTextRow(route.description, muted = true)
        }
    }
    MonoGroup(header = stringResource(R.string.settings_webhooks_address)) {
        MonoTextRow(route.url, mono = true, selectable = true)
        MonoDivider()
        val label = stringResource(R.string.settings_webhooks_address)
        MonoActionRow(
            stringResource(R.string.settings_webhooks_copy_address),
            onClick = { copyToClipboard(context, label, route.url) },
        )
    }
    MonoGroup(note = stringResource(R.string.settings_webhooks_deliver_only_note).takeIf { route.deliverOnly }) {
        MonoRow(
            stringResource(R.string.settings_webhooks_events),
            value = route.events.takeIf { it.isNotEmpty() }?.joinToString(", ") ?: stringResource(R.string.settings_webhooks_events_any),
        )
        MonoDivider()
        MonoRow(stringResource(R.string.settings_webhooks_delivers_to), value = route.deliver, mono = true)
        if (route.skills.isNotEmpty()) {
            MonoDivider()
            MonoRow(stringResource(R.string.settings_webhooks_skills), value = route.skills.joinToString(", "))
        }
    }
    if (route.prompt.isNotEmpty()) {
        MonoGroup(header = stringResource(R.string.settings_webhooks_prompt)) {
            MonoTextRow(route.prompt, selectable = true)
        }
    }
    MonoGroup {
        MonoActionRow(
            stringResource(R.string.settings_webhooks_delete),
            onClick = { webhooks.requestDelete(route.name) },
            icon = Icons.Filled.Delete,
            destructive = true,
            enabled = !state.busy,
            modifier = Modifier.testTag("settings-webhook-delete"),
        )
    }
}

/** New Webhook (`AdminWebhookCreateSheet`'s form): what starts it, where it delivers, the prompt. */
@Composable
private fun WebhookCreateDialog(model: AppModel, state: SettingsWebhooksState) {
    val webhooks = model.settings.webhooks
    val draft = state.createDraft
    fun set(change: (WebhookCreateDraft) -> WebhookCreateDraft) = webhooks.updateDraft(change)
    val problem = draft.validationError
    SettingsFormDialog(
        title = stringResource(R.string.settings_webhooks_new),
        confirmLabel = stringResource(R.string.settings_webhooks_create),
        confirmEnabled = problem == null && !state.busy,
        onConfirm = { webhooks.launchCreate() },
        onDismiss = { if (!state.busy) webhooks.cancelCreate() },
        modifier = Modifier.testTag(WEBHOOK_FORM_TAG),
    ) {
        OutlinedTextField(
            draft.name, { v -> set { it.copy(name = v) } },
            label = { Text(stringResource(R.string.settings_webhooks_form_name)) },
            placeholder = { Text("github-push") },
            singleLine = true, modifier = Modifier.fillMaxWidth().testTag("settings-webhook-form-name"),
        )
        OutlinedTextField(
            draft.description, { v -> set { it.copy(description = v) } },
            label = { Text(stringResource(R.string.settings_webhooks_form_description)) },
            placeholder = { Text(stringResource(R.string.settings_optional)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            draft.eventsText, { v -> set { it.copy(eventsText = v) } },
            label = { Text(stringResource(R.string.settings_webhooks_events)) },
            placeholder = { Text(stringResource(R.string.settings_webhooks_form_events_placeholder)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            draft.deliver, { v -> set { it.copy(deliver = v) } },
            label = { Text(stringResource(R.string.settings_webhooks_form_deliver)) },
            placeholder = { Text("log") },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        MonoSwitchRow(
            stringResource(R.string.settings_webhooks_form_deliver_only),
            checked = draft.deliverOnly,
            onCheckedChange = { on -> set { it.copy(deliverOnly = on) } },
        )
        MonoNote(stringResource(R.string.settings_webhooks_form_note))
        OutlinedTextField(
            draft.prompt, { v -> set { it.copy(prompt = v) } },
            label = { Text(stringResource(R.string.settings_webhooks_prompt)) },
            placeholder = { Text(stringResource(R.string.settings_webhooks_form_prompt_placeholder)) },
            minLines = 3, maxLines = 8, modifier = Modifier.fillMaxWidth().testTag("settings-webhook-form-prompt"),
        )
        OutlinedTextField(
            draft.skillsText, { v -> set { it.copy(skillsText = v) } },
            label = { Text(stringResource(R.string.settings_webhooks_skills)) },
            placeholder = { Text(stringResource(R.string.settings_webhooks_form_skills_placeholder)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        when {
            problem != null -> Text(problem, color = AngelosTheme.colors.warning, style = MaterialTheme.typography.bodyMedium)
            state.error != null -> Text(state.error.orEmpty(), color = AngelosTheme.colors.danger, style = MaterialTheme.typography.bodyMedium)
        }
    }
}

/**
 * The new route's signing secret, shown this once with its address (`AdminWebhookCreateSheet`'s
 * second step). Its window is `FLAG_SECURE`; it closes only with Done, and the secret goes with it.
 */
@Composable
private fun WebhookSecretDialog(created: WebhookCreatedSecret, onDone: () -> Unit) {
    val context = LocalContext.current
    val secretLabel = stringResource(R.string.settings_webhooks_secret_title)
    val addressLabel = stringResource(R.string.settings_webhooks_address)
    SecretAlertDialog(
        onDismissRequest = {},
        title = { Text(created.name) },
        text = {
            Column(
                Modifier.verticalScroll(rememberScrollState()).testTag(WEBHOOK_SECRET_TAG),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(secretLabel, style = MaterialTheme.typography.labelLarge)
                Text(created.secret, fontFamily = FontFamily.Monospace, modifier = Modifier.testTag(REVEALED_SECRET_TAG))
                TextButton(onClick = { copySensitiveToClipboard(context, secretLabel, created.secret) }) {
                    Text(stringResource(R.string.settings_webhooks_copy_secret))
                }
                Text(
                    stringResource(R.string.settings_webhooks_secret_note),
                    style = MaterialTheme.typography.bodySmall,
                    color = AngelosTheme.colors.muted,
                )
                Text(addressLabel, style = MaterialTheme.typography.labelLarge)
                Text(created.url, fontFamily = FontFamily.Monospace)
                TextButton(onClick = { copyToClipboard(context, addressLabel, created.url) }) {
                    Text(stringResource(R.string.settings_webhooks_copy_address))
                }
            }
        },
        confirmButton = { Button(onClick = onDone) { Text(stringResource(R.string.action_done)) } },
    )
}

/**
 * A Settings form in a dialog (the iOS sheets): its fields scrolling, then Cancel and [confirmLabel].
 * A form that takes a secret passes [secure], so its window is `FLAG_SECURE` too.
 */
@Composable
internal fun SettingsFormDialog(
    title: String,
    confirmLabel: String,
    confirmEnabled: Boolean,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    secure: Boolean = false,
    content: @Composable ColumnScope.() -> Unit,
) {
    val body = @Composable {
        Surface(shape = MaterialTheme.shapes.large, color = AngelosTheme.colors.window, modifier = modifier.fillMaxWidth(0.95f)) {
            Column(
                Modifier.verticalScroll(rememberScrollState()).padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(title, style = MaterialTheme.typography.titleLarge)
                content()
                Row(Modifier.align(Alignment.End), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    TextButton(onClick = onDismiss) { Text(stringResource(R.string.chat_cancel)) }
                    Spacer(Modifier.width(4.dp))
                    Button(onClick = onConfirm, enabled = confirmEnabled, modifier = Modifier.testTag("settings-form-confirm")) {
                        Text(confirmLabel)
                    }
                }
            }
        }
    }
    if (secure) {
        SecretDialog(onDismissRequest = onDismiss, usePlatformDefaultWidth = false) { body() }
    } else {
        AngelosDialog(onDismissRequest = onDismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) { body() }
    }
}
