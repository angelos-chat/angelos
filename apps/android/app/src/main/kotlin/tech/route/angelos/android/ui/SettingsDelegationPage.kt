package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.KeyboardType
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.DelegationLiveStatus
import tech.route.angelos.android.core.DelegationProfileRoute
import tech.route.angelos.android.core.DelegationRoutingState
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.DelegationRouteDraft
import tech.route.angelos.android.model.SettingsDelegationState
import tech.route.angelos.android.model.SettingsReasoningLevels

/** Test tag on the model route editor's dialog. */
internal const val DELEGATION_ROUTE_EDITOR_TAG = "settings-delegation-route-editor"

/**
 * Settings ▸ Delegation (`AdminDelegationView`): where subagents run, the named models they can
 * be sent to, the profiles they can be handed to, and what runs now. Profile routes are a draft
 * until Save; a model route's key is write-only and its editor is `FLAG_SECURE`.
 */
@Composable
internal fun SettingsDelegationPane(model: AppModel, modifier: Modifier = Modifier) {
    val settings = model.settings
    val delegation = settings.delegation
    val state by delegation.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    LaunchedEffect(shell.scope) { delegation.load() }
    var addingProfileRoute by remember { mutableStateOf(false) }
    var describing by remember { mutableStateOf<DelegationProfileRoute?>(null) }

    state.editingRoute?.let { DelegationRouteEditor(model, it, state) }
    state.pendingDeleteProfileRouteName?.let { name ->
        ConfirmDialog(
            title = stringResource(R.string.settings_delegation_remove_title, name),
            message = stringResource(R.string.settings_delegation_remove_profile_message),
            confirmLabel = stringResource(R.string.settings_delegation_remove),
            onConfirm = { delegation.confirmRemoveProfileRoute(name) },
            onDismiss = delegation::cancelRemoveProfileRoute,
        )
    }
    if (addingProfileRoute) {
        ProfileRouteAddDialog(state.profilesToRoute, onDismiss = { addingProfileRoute = false }) { name, description ->
            delegation.addProfileRoute(name, description)
            addingProfileRoute = false
        }
    }
    describing?.let { route ->
        ProfileRouteDescribeDialog(route, onDismiss = { describing = null }) { text ->
            delegation.updateProfileRoute(route.name, text)
            describing = null
        }
    }

    Column(modifier) {
        SettingsScopeHeader(state.busy || state.savingRoutes || state.routing?.isLoading == true) { delegation.launchLoad(force = true) }
        if (settings.scopeOptions.isEmpty()) {
            NoConnectedGateway(stringResource(R.string.settings_page_delegation))
            return@Column
        }
        MonoPage(Modifier.fillMaxSize()) {
            MonoBanner(state.error, state.notice)
            val routing = state.routing?.value
            if (routing != null) {
                BackendGroup(model, routing, state.busy)
                ModelRoutesGroup(model, routing, state.savingRoutes)
                ProfileRoutesGroup(model, state, onAdd = { addingProfileRoute = true }, onDescribe = { describing = it })
            } else {
                MonoGroup { MonoLoadRow(state.routing?.error) { delegation.launchLoad(force = true) } }
            }
            RunningNowGroup(model, state)
        }
    }
}

@Composable
private fun BackendGroup(model: AppModel, routing: DelegationRoutingState, busy: Boolean) {
    val delegation = model.settings.delegation
    val unavailable = stringResource(R.string.settings_delegation_unavailable)
    val options = routing.backends.map { it.name to if (it.available) it.label else "${it.label} ($unavailable)" }
        .let { list -> if (list.none { it.first == routing.configured }) list + (routing.configured to routing.configured) else list }
    val colors = AngelosTheme.colors
    MonoGroup(header = stringResource(R.string.settings_delegation_backend), note = stringResource(R.string.settings_delegation_backend_note)) {
        MonoPickerRow(
            stringResource(R.string.settings_delegation_backend),
            selected = routing.configured,
            options = options,
            onSelect = { delegation.launchSelectBackend(it) },
            enabled = !busy,
            modifier = Modifier.testTag("settings-delegation-backend"),
        )
        routing.backends.firstOrNull { it.name == routing.configured }?.let { backend ->
            if (backend.description.isNotEmpty()) {
                MonoDivider()
                MonoTextRow(backend.description, muted = true)
            }
            if (!backend.available) backend.reason?.let {
                MonoDivider()
                MonoTextRow(it, color = colors.warning)
            }
        }
        routing.blockedReason?.takeIf { it.isNotEmpty() }?.let {
            MonoDivider()
            MonoTextRow(it, color = colors.warning)
        }
    }
}

@Composable
private fun ModelRoutesGroup(model: AppModel, routing: DelegationRoutingState, busy: Boolean) {
    val delegation = model.settings.delegation
    val defaultWord = stringResource(R.string.settings_delegation_default)
    MonoGroup(header = stringResource(R.string.settings_delegation_model_routes), note = stringResource(R.string.settings_delegation_model_routes_note)) {
        routing.modelOptions.forEachIndexed { index, route ->
            if (index > 0) MonoDivider()
            MonoRow(
                title = route.name,
                subtitle = listOfNotNull("${route.provider} · ${route.model}", route.description.takeIf { it.isNotEmpty() }).joinToString("\n"),
                chevron = true,
                enabled = !busy,
                onClick = { delegation.beginEditRoute(route) },
                trailing = if (routing.modelDefault == route.name) ({ MonoBadge(defaultWord) }) else null,
                modifier = Modifier.testTag(settingsItemTag("route-${route.name}")),
            )
        }
        if (routing.modelOptions.isNotEmpty()) {
            MonoDivider()
            val none = stringResource(R.string.settings_delegation_none)
            MonoPickerRow(
                stringResource(R.string.settings_delegation_default_route),
                selected = routing.modelDefault.orEmpty(),
                options = listOf("" to none) + routing.modelOptions.map { it.name to it.name },
                onSelect = { delegation.launchSetDefaultRoute(it.ifEmpty { null }) },
                enabled = !busy,
            )
        }
        MonoDivider()
        MonoActionRow(
            stringResource(R.string.settings_delegation_add_model_route),
            onClick = delegation::beginCreateRoute,
            icon = Icons.Filled.Add,
            enabled = !busy,
            modifier = Modifier.testTag("settings-delegation-add-route"),
        )
    }
}

@Composable
private fun ProfileRoutesGroup(
    model: AppModel,
    state: SettingsDelegationState,
    onAdd: () -> Unit,
    onDescribe: (DelegationProfileRoute) -> Unit,
) {
    val delegation = model.settings.delegation
    val defaultWord = stringResource(R.string.settings_delegation_default)
    val removeLabel = stringResource(R.string.settings_delegation_remove)
    MonoGroup(header = stringResource(R.string.settings_delegation_profile_routes), note = stringResource(R.string.settings_delegation_profile_routes_note)) {
        state.profileRoutesDraft.forEachIndexed { index, route ->
            if (index > 0) MonoDivider()
            MonoRow(
                title = route.name,
                subtitle = route.description.ifEmpty { stringResource(R.string.settings_delegation_no_description) },
                onClick = { onDescribe(route) },
                trailing = {
                    if (state.profileDefaultDraft == route.name) MonoBadge(defaultWord)
                    IconButton(onClick = { delegation.requestRemoveProfileRoute(route.name) }) {
                        Icon(Icons.Filled.Delete, contentDescription = "$removeLabel ${route.name}", tint = AngelosTheme.colors.muted)
                    }
                },
                modifier = Modifier.testTag(settingsItemTag("profile-${route.name}")),
            )
        }
        if (state.profileRoutesDraft.isNotEmpty()) {
            MonoDivider()
            MonoPickerRow(
                stringResource(R.string.settings_delegation_default_profile),
                selected = state.profileDefaultDraft.orEmpty(),
                options = listOf("" to stringResource(R.string.settings_delegation_none)) + state.profileRoutesDraft.map { it.name to it.name },
                onSelect = { delegation.setProfileDefault(it.ifEmpty { null }) },
            )
        }
        MonoDivider()
        MonoActionRow(
            stringResource(R.string.settings_delegation_add_profile_route),
            onClick = onAdd,
            icon = Icons.Filled.Add,
            enabled = state.profilesToRoute.isNotEmpty(),
            modifier = Modifier.testTag("settings-delegation-add-profile"),
        )
        if (state.profileRoutesDirty) {
            MonoDivider()
            MonoActionRow(
                stringResource(if (state.savingRoutes) R.string.settings_saving else R.string.settings_delegation_save_profile_routes),
                onClick = { delegation.launchSaveProfileRoutes() },
                icon = Icons.Filled.Check,
                enabled = !state.savingRoutes,
                modifier = Modifier.testTag("settings-delegation-save-profiles"),
            )
            MonoDivider()
            MonoActionRow(
                stringResource(R.string.settings_discard_changes),
                onClick = delegation::discardProfileRoutes,
                destructive = true,
                enabled = !state.savingRoutes,
            )
        }
    }
}

@Composable
private fun RunningNowGroup(model: AppModel, state: SettingsDelegationState) {
    val delegation = model.settings.delegation
    MonoGroup(header = stringResource(R.string.settings_delegation_running_now), note = stringResource(R.string.settings_delegation_running_note)) {
        val live = state.liveStatus?.value
        if (live == null) {
            MonoLoadRow(state.liveStatus?.error) { delegation.launchLoad(force = true) }
        } else {
            LiveRows(model, live, state.busy)
        }
    }
}

@Composable
private fun LiveRows(model: AppModel, live: DelegationLiveStatus, busy: Boolean) {
    val delegation = model.settings.delegation
    MonoSwitchRow(
        stringResource(R.string.settings_delegation_paused),
        checked = live.paused,
        onCheckedChange = { delegation.launchSetPaused(it) },
        enabled = !busy,
        modifier = Modifier.testTag("settings-delegation-paused"),
    )
    MonoDivider()
    MonoRow(stringResource(R.string.settings_delegation_deepest), value = live.maxSpawnDepth.toString())
    MonoDivider()
    MonoRow(stringResource(R.string.settings_delegation_most_at_once), value = live.maxConcurrentChildren.toString())
    MonoDivider()
    if (live.active.isEmpty()) MonoTextRow(stringResource(R.string.settings_delegation_none_running), muted = true)
    live.active.forEachIndexed { index, agent ->
        if (index > 0) MonoDivider()
        MonoRow(agent.goal, subtitle = listOfNotNull(agent.status, agent.model, agent.lastTool).joinToString(" · "))
    }
}

/**
 * Add or edit a model route (`AdminDelegationRouteEditor`). The key is write-only: a saved one
 * shows as its preview, and a blank field keeps it. Delete asks first, here.
 */
@Composable
private fun DelegationRouteEditor(model: AppModel, draft: DelegationRouteDraft, state: SettingsDelegationState) {
    val delegation = model.settings.delegation
    val check = draft.validate(delegation.otherRouteNames(draft))
    fun set(change: (DelegationRouteDraft) -> DelegationRouteDraft) = delegation.updateRoute(change)
    val colors = AngelosTheme.colors

    state.pendingDeleteModelRouteName?.let { name ->
        ConfirmDialog(
            title = stringResource(R.string.settings_webhooks_delete_title, name),
            message = stringResource(R.string.settings_delegation_delete_route_message),
            confirmLabel = stringResource(R.string.settings_delegation_delete_route_confirm),
            onConfirm = { delegation.launchConfirmDeleteRoute(name) },
            onDismiss = delegation::cancelDeleteRoute,
        )
    }

    @Composable
    fun problem(message: String?) {
        message?.let { Text(it, color = colors.danger, style = MaterialTheme.typography.bodySmall) }
    }

    SettingsFormDialog(
        title = stringResource(if (draft.isNew) R.string.settings_delegation_new_route else R.string.settings_delegation_route),
        confirmLabel = stringResource(R.string.gateway_save_action),
        confirmEnabled = check.valid && !state.savingRoutes,
        onConfirm = { delegation.launchSaveRouteDraft() },
        onDismiss = delegation::dismissRouteEditor,
        secure = true,
        modifier = Modifier.testTag(DELEGATION_ROUTE_EDITOR_TAG),
    ) {
        OutlinedTextField(
            draft.name, { v -> set { it.copy(name = v) } },
            label = { Text(stringResource(R.string.settings_webhooks_form_name)) }, placeholder = { Text("fast-coder") },
            singleLine = true, modifier = Modifier.fillMaxWidth().testTag("settings-route-name"),
        )
        problem(check.nameError)
        OutlinedTextField(
            draft.description, { v -> set { it.copy(description = v) } },
            label = { Text(stringResource(R.string.settings_webhooks_form_description)) },
            placeholder = { Text(stringResource(R.string.settings_delegation_when_to_use)) },
            modifier = Modifier.fillMaxWidth().testTag("settings-route-description"),
        )
        problem(check.descriptionError)
        OutlinedTextField(
            draft.provider, { v -> set { it.copy(provider = v) } },
            label = { Text(stringResource(R.string.settings_delegation_provider)) }, placeholder = { Text("openrouter") },
            singleLine = true, modifier = Modifier.fillMaxWidth().testTag("settings-route-provider"),
        )
        problem(check.providerError)
        OutlinedTextField(
            draft.model, { v -> set { it.copy(model = v) } },
            label = { Text(stringResource(R.string.settings_delegation_model)) },
            singleLine = true, modifier = Modifier.fillMaxWidth().testTag("settings-route-model"),
        )
        problem(check.modelError)
        val levels = SettingsReasoningLevels.map { it to reasoningLabel(it) }
        MonoPickerRow(
            stringResource(R.string.settings_delegation_reasoning),
            selected = draft.reasoningEffort,
            options = listOf("" to stringResource(R.string.settings_delegation_reasoning_default)) + levels +
                listOfNotNull((draft.reasoningEffort to draft.reasoningEffort).takeIf { draft.reasoningEffort.isNotEmpty() && draft.reasoningEffort !in SettingsReasoningLevels }),
            onSelect = { v -> set { it.copy(reasoningEffort = v) } },
        )
        MonoNote(stringResource(R.string.settings_delegation_advanced))
        OutlinedTextField(
            draft.baseUrl, { v -> set { it.copy(baseUrl = v) } },
            label = { Text(stringResource(R.string.settings_delegation_endpoint)) },
            placeholder = { Text(stringResource(R.string.settings_delegation_provider_default)) },
            singleLine = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri), modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            draft.apiMode, { v -> set { it.copy(apiMode = v) } },
            label = { Text(stringResource(R.string.settings_delegation_api_mode)) },
            placeholder = { Text(stringResource(R.string.settings_delegation_auto_detect)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            draft.serviceTier, { v -> set { it.copy(serviceTier = v) } },
            label = { Text(stringResource(R.string.settings_delegation_service_tier)) },
            placeholder = { Text(stringResource(R.string.settings_delegation_reasoning_default)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        SecretTextField(
            draft.newApiKey, { v -> set { it.copy(newApiKey = v) } },
            draft.apiKeyPreview?.let { stringResource(R.string.settings_delegation_key_saved, it) }
                ?: stringResource(R.string.settings_delegation_key_optional),
            Modifier.fillMaxWidth(),
        )
        MonoSwitchRow(stringResource(R.string.settings_delegation_daybreak), checked = draft.daybreak, onCheckedChange = { on -> set { it.copy(daybreak = on) } })
        if (!draft.isNew) draft.originalName?.let { name ->
            MonoActionRow(
                stringResource(R.string.settings_delegation_delete_route),
                onClick = { delegation.requestDeleteRoute(name) },
                icon = Icons.Filled.Delete,
                destructive = true,
                modifier = Modifier.testTag("settings-route-delete"),
            )
        }
        state.error?.let { Text(it, color = colors.danger) }
    }
}

/** Add a profile route: a profile the gateway has, and what it is for (`AdminProfileRouteSheet`). */
@Composable
private fun ProfileRouteAddDialog(choices: List<String>, onDismiss: () -> Unit, onAdd: (String, String) -> Unit) {
    var name by remember { mutableStateOf("") }
    var description by remember { mutableStateOf("") }
    SettingsFormDialog(
        title = stringResource(R.string.settings_delegation_profile_route),
        confirmLabel = stringResource(R.string.gateway_add_action),
        confirmEnabled = name.isNotEmpty(),
        onConfirm = { onAdd(name, description) },
        onDismiss = onDismiss,
    ) {
        MonoPickerRow(
            stringResource(R.string.settings_delegation_profile),
            selected = name,
            options = listOf("" to stringResource(R.string.settings_choose)) + choices.map { it to it },
            onSelect = { name = it },
            modifier = Modifier.testTag("settings-profile-route-pick"),
        )
        OutlinedTextField(
            description, { description = it },
            label = { Text(stringResource(R.string.settings_webhooks_form_description)) },
            placeholder = { Text(stringResource(R.string.settings_delegation_what_for)) },
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

/** What a profile route is for: the agent reads it when it picks a profile to hand work to. */
@Composable
private fun ProfileRouteDescribeDialog(route: DelegationProfileRoute, onDismiss: () -> Unit, onDone: (String) -> Unit) {
    var text by remember(route.name) { mutableStateOf(route.description) }
    AngelosAlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.settings_delegation_describe_title, route.name)) },
        text = {
            Column {
                Text(stringResource(R.string.settings_delegation_describe_message), color = AngelosTheme.colors.muted)
                OutlinedTextField(
                    text, { text = it },
                    label = { Text(stringResource(R.string.settings_webhooks_form_description)) },
                    modifier = Modifier.fillMaxWidth().testTag("settings-profile-route-description"),
                )
            }
        },
        confirmButton = { Button(onClick = { onDone(text) }) { Text(stringResource(R.string.action_done)) } },
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.chat_cancel)) } },
    )
}
