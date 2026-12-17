package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Share
import androidx.compose.material.icons.filled.Star
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ProfileListEntry
import tech.route.angelos.android.designsystem.NavigationLayout
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.currentNavigationLayout
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ProfileCreateDraft
import tech.route.angelos.android.model.ProfileEdit
import tech.route.angelos.android.model.SettingsProfilesState
import tech.route.angelos.android.platform.copyToClipboard

/** Test tag on the New Profile form's dialog. */
internal const val PROFILE_CREATE_TAG = "settings-profile-create"

/**
 * Settings ▸ Profiles (`AdminProfilesView`): the gateway's agent profiles, then one over the list.
 * A profile's description (or one Hermes writes), its default model and `SOUL.md`; rename, export,
 * the command that sets it up on a computer, and delete (after asking). New Profile and Import are
 * at the list's foot. Archives are written and read on the gateway's host.
 */
@Composable
internal fun SettingsProfilesPane(model: AppModel, modifier: Modifier = Modifier) {
    val settings = model.settings
    val profiles = settings.profiles
    val state by profiles.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    LaunchedEffect(shell.scope?.gatewayId) { profiles.load() }
    var creating by rememberSaveable { mutableStateOf(false) }
    var importing by rememberSaveable { mutableStateOf(false) }
    // Another profile picked while the open one has unsaved edits: held until the user says.
    var pendingOpen by remember { mutableStateOf<Pair<String, List<ProfileEdit>>?>(null) }

    fun requestOpen(name: String) {
        val losses = state.unsavedEdits
        if (name != state.selectedProfile?.name && losses.isNotEmpty()) pendingOpen = name to losses else profiles.launchOpen(name)
    }

    pendingOpen?.let { (name, losses) ->
        val current = state.selectedProfile?.name.orEmpty()
        ConfirmDialog(
            title = stringResource(R.string.settings_profiles_discard_title, current),
            message = stringResource(R.string.settings_profiles_discard_message, losses.map { editLabel(it) }.joinToString(", "), current),
            confirmLabel = stringResource(R.string.settings_profiles_discard_open),
            onConfirm = {
                pendingOpen = null
                profiles.launchOpen(name)
            },
            onDismiss = { pendingOpen = null },
        )
    }
    state.pendingDelete?.let { entry ->
        ConfirmDialog(
            title = stringResource(R.string.settings_webhooks_delete_title, entry.name),
            message = stringResource(R.string.settings_profiles_delete_message),
            confirmLabel = stringResource(R.string.settings_profiles_delete_confirm),
            onConfirm = {
                profiles.cancelDelete()
                profiles.launchConfirmDelete(entry)
            },
            onDismiss = profiles::cancelDelete,
        )
    }
    if (creating) ProfileCreateDialog(model, state, onDone = { creating = false })
    if (importing) ProfileImportDialog(model, state, onDone = { importing = false })

    Column(modifier) {
        SettingsScopeHeader(state.saving || state.list?.isLoading == true) { profiles.launchLoad(force = true) }
        if (settings.scopeOptions.isEmpty()) {
            NoConnectedGateway(stringResource(R.string.settings_page_profiles))
            return@Column
        }
        val open = shell.detail?.let { name -> state.profiles.firstOrNull { it.name == name } }
        MonoPage(Modifier.fillMaxSize()) {
            if (open != null) {
                ProfileDetail(model, open, state)
            } else {
                ProfileList(model, state, ::requestOpen, onCreate = { creating = true }, onImport = { importing = true })
            }
        }
    }
}

@Composable
private fun editLabel(edit: ProfileEdit): String = stringResource(
    when (edit) {
        ProfileEdit.Description -> R.string.settings_profiles_edit_description
        ProfileEdit.DefaultModel -> R.string.settings_profiles_edit_model
        ProfileEdit.Soul -> R.string.settings_profiles_edit_soul
    },
)

@Composable
private fun ColumnScope.ProfileList(
    model: AppModel,
    state: SettingsProfilesState,
    onOpen: (String) -> Unit,
    onCreate: () -> Unit,
    onImport: () -> Unit,
) {
    val profiles = model.settings.profiles
    MonoBanner(state.error, state.notice)
    if (state.profiles.size > 1) {
        OutlinedTextField(
            state.searchQuery, profiles::setSearchQuery,
            label = { Text(stringResource(R.string.settings_profiles_search)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
    }
    MonoGroup(note = stringResource(R.string.settings_profiles_note)) {
        if (state.list?.value == null) {
            MonoLoadRow(state.list?.error) { profiles.launchLoad(force = true) }
        } else {
            val defaultWord = stringResource(R.string.settings_delegation_default)
            state.filteredProfiles.forEachIndexed { index, entry ->
                if (index > 0) MonoDivider()
                MonoRow(
                    title = entry.displayName.ifEmpty { entry.name },
                    subtitle = entry.description.ifEmpty { entry.model },
                    chevron = true,
                    enabled = !state.saving && !state.soulSaving,
                    onClick = { onOpen(entry.name) },
                    trailing = if (entry.isDefault) ({ MonoBadge(defaultWord) }) else null,
                    modifier = Modifier.testTag(settingsItemTag(entry.name)),
                )
            }
            if (state.filteredProfiles.isEmpty()) MonoTextRow(stringResource(R.string.settings_profiles_none_match), muted = true)
            MonoDivider()
            MonoActionRow(
                stringResource(R.string.settings_profiles_new),
                onClick = onCreate,
                icon = Icons.Filled.Add,
                enabled = !state.saving,
                modifier = Modifier.testTag("settings-profiles-new"),
            )
            MonoDivider()
            MonoActionRow(stringResource(R.string.settings_profiles_import), onClick = onImport, enabled = !state.saving)
        }
    }
}

/** The open profile. */
@Composable
private fun ColumnScope.ProfileDetail(model: AppModel, entry: ProfileListEntry, state: SettingsProfilesState) {
    val settings = model.settings
    val profiles = settings.profiles
    val context = LocalContext.current
    val colors = AngelosTheme.colors
    var renaming by remember { mutableStateOf(false) }
    var exportPath by rememberSaveable(entry.name) { mutableStateOf("") }
    var exportAsked by remember { mutableStateOf(false) }
    var overwrite by rememberSaveable(entry.name) { mutableStateOf(false) }

    if (renaming) ProfileRenameDialog(entry, onDismiss = { renaming = false }) { newName ->
        renaming = false
        profiles.launchRename(entry.name, newName)
    }
    if (exportAsked) {
        ConfirmDialog(
            title = stringResource(R.string.settings_profiles_export_title, entry.name),
            message = stringResource(R.string.settings_profiles_export_message),
            confirmLabel = stringResource(R.string.settings_profiles_export_confirm),
            destructive = false,
            onConfirm = {
                exportAsked = false
                profiles.launchExport(entry.name, exportPath)
            },
            onDismiss = { exportAsked = false },
        )
    }

    if (currentNavigationLayout() != NavigationLayout.BottomBar) {
        MonoBackRow(stringResource(R.string.settings_page_profiles), settings::closeDetail)
    }
    Text(
        entry.displayName.ifEmpty { entry.name },
        style = MaterialTheme.typography.titleLarge,
        color = colors.text,
        modifier = Modifier.padding(horizontal = 6.dp).testTag(SETTINGS_DETAIL_TAG),
    )
    MonoBanner(state.error, state.notice)

    MonoGroup {
        MonoRow(stringResource(R.string.settings_webhooks_form_name), value = entry.name, mono = true)
        if (entry.displayName.isNotEmpty()) {
            MonoDivider()
            MonoRow(stringResource(R.string.settings_profiles_shown_as), value = entry.displayName)
        }
        MonoDivider()
        MonoRow(stringResource(R.string.settings_webhooks_skills), value = entry.skillCount.toString())
        if (entry.gatewayRunning) {
            MonoDivider()
            MonoTextRow(stringResource(R.string.settings_profiles_runs_gateway), muted = true)
        }
        MonoDivider()
        MonoTextRow(entry.path, mono = true, muted = true, selectable = true)
        MonoDivider()
        MonoActionRow(
            stringResource(if (entry.isDefault) R.string.settings_profiles_change_shown_name else R.string.settings_profiles_rename),
            onClick = { renaming = true },
            icon = Icons.Filled.Edit,
            enabled = !state.saving,
            modifier = Modifier.testTag("settings-profile-rename"),
        )
    }

    MonoGroup(header = stringResource(R.string.settings_webhooks_form_description), note = stringResource(R.string.settings_profiles_description_note)) {
        MonoField {
            OutlinedTextField(
                state.descriptionDraft, { v -> profiles.updateDrafts { it.copy(descriptionDraft = v) } },
                placeholder = { Text(stringResource(R.string.settings_profiles_what_for)) },
                minLines = 2, maxLines = 6, modifier = Modifier.fillMaxWidth().testTag("settings-profile-description"),
            )
        }
        if (entry.descriptionAuto) MonoTextRow(stringResource(R.string.settings_profiles_written_by_hermes), muted = true)
        MonoDivider()
        MonoActionRow(
            stringResource(R.string.settings_profiles_save_description),
            onClick = { profiles.launchSaveDescription() },
            icon = Icons.Filled.Check,
            enabled = !state.saving && state.descriptionDraft != entry.description,
            modifier = Modifier.testTag("settings-profile-save-description"),
        )
        MonoDivider()
        MonoSwitchRow(stringResource(R.string.settings_profiles_replace_description), checked = overwrite, onCheckedChange = { overwrite = it })
        MonoDivider()
        MonoActionRow(
            stringResource(R.string.settings_profiles_describe_auto),
            onClick = { profiles.launchAutoDescribe(overwrite) },
            icon = Icons.Filled.Star,
            enabled = !state.saving,
        )
    }

    MonoGroup(header = stringResource(R.string.settings_profiles_default_model), note = stringResource(R.string.settings_profiles_default_model_note)) {
        MonoField {
            OutlinedTextField(
                state.providerDraft, { v -> profiles.updateDrafts { it.copy(providerDraft = v) } },
                label = { Text(stringResource(R.string.settings_delegation_provider)) },
                placeholder = { Text(stringResource(R.string.settings_profiles_gateway_default)) },
                singleLine = true, modifier = Modifier.fillMaxWidth(),
            )
        }
        MonoField {
            OutlinedTextField(
                state.modelDraft, { v -> profiles.updateDrafts { it.copy(modelDraft = v) } },
                label = { Text(stringResource(R.string.settings_delegation_model)) },
                placeholder = { Text(stringResource(R.string.settings_profiles_gateway_default)) },
                singleLine = true, modifier = Modifier.fillMaxWidth().testTag("settings-profile-model"),
            )
        }
        MonoDivider()
        MonoActionRow(
            stringResource(R.string.settings_profiles_save_model),
            onClick = { profiles.launchSaveModel() },
            icon = Icons.Filled.Check,
            enabled = !state.saving && (state.providerDraft != entry.provider.orEmpty() || state.modelDraft != entry.model.orEmpty()),
        )
    }

    MonoGroup(header = "SOUL.md", note = stringResource(R.string.settings_profiles_soul_note)) {
        if (state.soulLoading) {
            MonoLoadRow(null) {}
        } else {
            MonoField {
                OutlinedTextField(
                    state.soulDraft, { v -> profiles.updateDrafts { it.copy(soulDraft = v) } },
                    textStyle = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace),
                    minLines = 8, modifier = Modifier.fillMaxWidth().testTag("settings-profile-soul"),
                )
            }
            if (!state.soulExists) MonoTextRow(stringResource(R.string.settings_profiles_no_soul), muted = true)
            MonoDivider()
            MonoActionRow(
                stringResource(if (state.soulSaving) R.string.settings_saving else R.string.settings_profiles_save_soul),
                onClick = { profiles.launchSaveSoul() },
                icon = Icons.Filled.Check,
                enabled = state.isSoulDirty && !state.soulSaving,
                modifier = Modifier.testTag("settings-profile-save-soul"),
            )
            if (state.isSoulDirty) {
                MonoDivider()
                MonoActionRow(stringResource(R.string.settings_profiles_revert), onClick = profiles::revertSoul, icon = Icons.Filled.Refresh, destructive = true)
            }
        }
    }

    state.setupCommand?.takeIf { it.isNotEmpty() }?.let { command ->
        MonoGroup(header = stringResource(R.string.settings_profiles_command_line), note = stringResource(R.string.settings_profiles_command_note)) {
            MonoTextRow(command, mono = true, selectable = true)
            MonoDivider()
            val label = stringResource(R.string.settings_profiles_command_line)
            MonoActionRow(stringResource(R.string.settings_profiles_copy_command), onClick = { copyToClipboard(context, label, command) })
        }
    }

    MonoGroup(header = stringResource(R.string.settings_profiles_export), note = stringResource(R.string.settings_profiles_export_note)) {
        MonoField {
            OutlinedTextField(
                exportPath, { exportPath = it },
                label = { Text(stringResource(R.string.settings_profiles_archive_path)) },
                placeholder = { Text(stringResource(R.string.settings_profiles_default_location)) },
                singleLine = true, modifier = Modifier.fillMaxWidth(),
            )
        }
        MonoDivider()
        MonoActionRow(stringResource(R.string.settings_profiles_export_archive), onClick = { exportAsked = true }, icon = Icons.Filled.Share, enabled = !state.saving)
        state.lastExportArchive?.let { archive ->
            MonoDivider()
            MonoTextRow(archive, mono = true, selectable = true)
            MonoDivider()
            val label = stringResource(R.string.settings_profiles_archive_path)
            MonoActionRow(stringResource(R.string.settings_profiles_copy_path), onClick = { copyToClipboard(context, label, archive) })
        }
    }

    if (!entry.isDefault) {
        MonoGroup {
            MonoActionRow(
                stringResource(R.string.settings_profiles_delete),
                onClick = { profiles.requestDelete(entry) },
                icon = Icons.Filled.Delete,
                destructive = true,
                enabled = !state.saving,
                modifier = Modifier.testTag("settings-profile-delete"),
            )
        }
    }
}

/** Rename a profile, or the default profile's shown name (it keeps its own). */
@Composable
private fun ProfileRenameDialog(entry: ProfileListEntry, onDismiss: () -> Unit, onSave: (String) -> Unit) {
    var name by remember(entry.name) { mutableStateOf(if (entry.isDefault) entry.displayName else entry.name) }
    AngelosAlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(if (entry.isDefault) R.string.settings_profiles_shown_name else R.string.settings_profiles_rename_title)) },
        text = {
            Column {
                Text(
                    stringResource(if (entry.isDefault) R.string.settings_profiles_shown_name_message else R.string.settings_profiles_rename_message),
                    color = AngelosTheme.colors.muted,
                )
                OutlinedTextField(name, { name = it }, singleLine = true, modifier = Modifier.fillMaxWidth().testTag("settings-profile-new-name"))
            }
        },
        confirmButton = {
            Button(onClick = { onSave(name.trim()) }, enabled = entry.isDefault || name.isNotBlank()) {
                Text(stringResource(R.string.gateway_save_action))
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.chat_cancel)) } },
    )
}

/** New Profile (`AdminProfileCreateSheet`): a name, what to copy from, a default model and an optional `SOUL.md`. */
@Composable
private fun ProfileCreateDialog(model: AppModel, state: SettingsProfilesState, onDone: () -> Unit) {
    val profiles = model.settings.profiles
    var draft by remember { mutableStateOf(ProfileCreateDraft()) }
    val problem = draft.nameProblem
    SettingsFormDialog(
        title = stringResource(R.string.settings_profiles_new_title),
        confirmLabel = stringResource(R.string.settings_webhooks_create),
        confirmEnabled = problem == null && !state.saving,
        onConfirm = { profiles.launchCreate(draft) { created -> if (created) onDone() } },
        onDismiss = onDone,
        modifier = Modifier.testTag(PROFILE_CREATE_TAG),
    ) {
        OutlinedTextField(
            draft.name, { draft = draft.copy(name = it) },
            label = { Text(stringResource(R.string.settings_webhooks_form_name)) }, placeholder = { Text("research") },
            singleLine = true, modifier = Modifier.fillMaxWidth().testTag("settings-profile-create-name"),
        )
        if (draft.trimmedName.isNotEmpty() && problem != null) {
            Text(
                stringResource(
                    when (problem) {
                        ProfileCreateDraft.NameProblem.Empty -> R.string.settings_profiles_name_empty
                        ProfileCreateDraft.NameProblem.Taken -> R.string.settings_profiles_name_taken
                        ProfileCreateDraft.NameProblem.Invalid -> R.string.settings_profiles_name_rule
                    },
                ),
                color = AngelosTheme.colors.danger,
                style = MaterialTheme.typography.bodySmall,
            )
        } else {
            MonoNote(stringResource(R.string.settings_profiles_name_rule))
        }
        MonoPickerRow(
            stringResource(R.string.settings_profiles_copy_from),
            selected = draft.cloneFrom.orEmpty(),
            options = listOf("" to stringResource(R.string.settings_profiles_gateways_choice)) + state.profiles.map { it.name to it.name },
            onSelect = { draft = draft.copy(cloneFrom = it.ifEmpty { null }) },
        )
        MonoSwitchRow(stringResource(R.string.settings_profiles_copy_config), checked = draft.cloneConfig, onCheckedChange = { draft = draft.copy(cloneConfig = it) })
        MonoNote(stringResource(R.string.settings_profiles_copy_config_note))
        OutlinedTextField(
            draft.provider, { draft = draft.copy(provider = it) },
            label = { Text(stringResource(R.string.settings_delegation_provider)) },
            placeholder = { Text(stringResource(R.string.settings_profiles_gateway_default)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            draft.model, { draft = draft.copy(model = it) },
            label = { Text(stringResource(R.string.settings_delegation_model)) },
            placeholder = { Text(stringResource(R.string.settings_profiles_gateway_default)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            draft.soul, { draft = draft.copy(soul = it) },
            label = { Text(stringResource(R.string.settings_profiles_soul_optional)) },
            textStyle = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace),
            minLines = 4, modifier = Modifier.fillMaxWidth(),
        )
        MonoSwitchRow(stringResource(R.string.settings_profiles_no_alias), checked = draft.noAlias, onCheckedChange = { draft = draft.copy(noAlias = it) })
        MonoNote(stringResource(R.string.settings_profiles_no_alias_note))
        state.error?.let { Text(it, color = AngelosTheme.colors.danger) }
    }
}

/** Import a profile from an archive already on the gateway's host; it asks first. */
@Composable
private fun ProfileImportDialog(model: AppModel, state: SettingsProfilesState, onDone: () -> Unit) {
    val profiles = model.settings.profiles
    var archive by remember { mutableStateOf("") }
    var name by remember { mutableStateOf("") }
    var asked by remember { mutableStateOf(false) }
    if (asked) {
        ConfirmDialog(
            title = stringResource(R.string.settings_profiles_import_title),
            message = stringResource(R.string.settings_profiles_import_message, archive.trim()),
            confirmLabel = stringResource(R.string.settings_profiles_import_confirm),
            destructive = false,
            onConfirm = {
                asked = false
                profiles.launchImport(archive, name) { imported -> if (imported) onDone() }
            },
            onDismiss = { asked = false },
        )
    }
    SettingsFormDialog(
        title = stringResource(R.string.settings_profiles_import_title),
        confirmLabel = stringResource(R.string.settings_profiles_import_ellipsis),
        confirmEnabled = archive.isNotBlank() && !state.saving,
        onConfirm = { asked = true },
        onDismiss = onDone,
    ) {
        OutlinedTextField(
            archive, { archive = it },
            label = { Text(stringResource(R.string.settings_profiles_archive)) }, placeholder = { Text("/path/on/the/host/profile.tar.gz") },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            name, { name = it },
            label = { Text(stringResource(R.string.settings_webhooks_form_name)) },
            placeholder = { Text(stringResource(R.string.settings_profiles_keep_archives)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        MonoNote(stringResource(R.string.settings_profiles_import_note))
        state.error?.let { Text(it, color = AngelosTheme.colors.danger) }
    }
}
