package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Star
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.AuxReasoningUpdate
import tech.route.angelos.android.core.AuxiliaryTaskAssignment
import tech.route.angelos.android.core.MoaModelSlot
import tech.route.angelos.android.core.SettingsModelCapabilities
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ModelPick
import tech.route.angelos.android.model.ModelPickTarget
import tech.route.angelos.android.model.SettingsModelsState
import tech.route.angelos.android.model.SettingsReasoningLevels
import tech.route.angelos.android.model.isAutomaticModelProvider
import kotlinx.coroutines.launch

/** Test tag on the model picker's dialog. */
internal const val MODEL_PICKER_TAG = "settings-model-picker"

/**
 * Settings ▸ Models (`AdminModelsView`): the main model, Mixture of Agents' slots and the models
 * the auxiliary tasks use, in the settings sketch's order. Each part loads on its own, so an older
 * gateway without one still shows the rest. An expensive model asks first; so does a reset.
 */
@Composable
internal fun SettingsModelsPane(model: AppModel, modifier: Modifier = Modifier) {
    val settings = model.settings
    val models = settings.models
    val state by models.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    LaunchedEffect(shell.scope) { models.load() }

    state.picking?.let { ModelPickerDialog(model, it, state) }
    state.expensiveConfirmation?.let { pending ->
        ModelSwitchNoticeDialog(
            message = pending.message,
            targetModel = pending.request.model,
            onDismiss = models::cancelExpensive,
            onConfirm = {
                models.cancelExpensive()
                models.launchConfirmExpensive(pending)
            },
            modifier = Modifier.testTag("settings-models-expensive"),
        )
    }
    if (state.resetAuxConfirmation) {
        ConfirmDialog(
            title = stringResource(R.string.settings_models_reset_title),
            message = stringResource(R.string.settings_models_reset_message),
            confirmLabel = stringResource(R.string.settings_models_reset),
            onConfirm = { models.launchConfirmResetAllAuxiliary() },
            onDismiss = models::cancelResetAllAuxiliary,
        )
    }

    Column(modifier) {
        SettingsScopeHeader(state.saving || state.info?.isLoading == true) { models.launchLoad(force = true, refresh = true) }
        if (settings.scopeOptions.isEmpty()) {
            NoConnectedGateway(stringResource(R.string.settings_page_models))
            return@Column
        }
        MonoPage(Modifier.fillMaxSize()) {
            MonoBanner(state.error, state.notice)
            MainModelGroup(model, state)
            if (state.staleAuxNotice.isNotEmpty()) StaleGroup(model, state)
            MoaGroup(model, state)
            AuxiliaryGroup(model, state)
        }
    }
}

@Composable
private fun MainModelGroup(model: AppModel, state: SettingsModelsState) {
    val models = model.settings.models
    MonoGroup(header = stringResource(R.string.settings_models_main), note = stringResource(R.string.settings_models_main_note)) {
        val info = state.info?.value
        if (info == null) {
            MonoLoadRow(state.info?.error) { models.launchLoad(force = true) }
        } else {
            MonoRow(
                stringResource(R.string.settings_delegation_model),
                subtitle = info.provider.ifEmpty { "—" },
                value = info.model.ifEmpty { "—" },
                mono = true,
                chevron = true,
                enabled = !state.saving && state.options?.value != null,
                onClick = { models.openPicker(ModelPickTarget.Main, info.provider, info.model) },
                modifier = Modifier.testTag("settings-models-main"),
            )
            if (info.effectiveContextLength > 0u) {
                MonoDivider()
                MonoRow(
                    stringResource(R.string.settings_models_context),
                    value = stringResource(R.string.settings_models_tokens, "%,d".format(info.effectiveContextLength.toLong())),
                )
            }
            abilities(info.capabilities)?.let {
                MonoDivider()
                MonoRow(stringResource(R.string.settings_models_supports), value = it)
            }
        }
    }
}

@Composable
private fun abilities(capabilities: SettingsModelCapabilities): String? = listOfNotNull(
    stringResource(R.string.settings_models_ability_tools).takeIf { capabilities.supportsTools == true },
    stringResource(R.string.settings_models_ability_images).takeIf { capabilities.supportsVision == true },
    stringResource(R.string.settings_models_ability_reasoning).takeIf { capabilities.supportsReasoning == true || capabilities.reasoning == true },
    stringResource(R.string.settings_models_ability_fast).takeIf { capabilities.fast == true },
).takeIf { it.isNotEmpty() }?.joinToString(", ")

@Composable
private fun StaleGroup(model: AppModel, state: SettingsModelsState) {
    val models = model.settings.models
    MonoGroup(header = stringResource(R.string.settings_models_stale), note = stringResource(R.string.settings_models_stale_note)) {
        state.staleAuxNotice.forEachIndexed { index, pin ->
            if (index > 0) MonoDivider()
            MonoRow(pin.task, value = "${pin.provider} · ${pin.model}")
        }
        MonoDivider()
        MonoActionRow(
            stringResource(R.string.settings_models_reset_all),
            onClick = models::requestResetAllAuxiliary,
            icon = Icons.Filled.Refresh,
            destructive = true,
            enabled = !state.saving,
        )
    }
}

/** Mixture of Agents: the default preset's reference models and the aggregator; saving does not turn it on. */
@Composable
private fun MoaGroup(model: AppModel, state: SettingsModelsState) {
    val models = model.settings.models
    val canPick = !state.saving && state.options?.value != null
    MonoGroup(header = stringResource(R.string.settings_models_moa), note = stringResource(R.string.settings_models_moa_note)) {
        val draft = state.moaDraft
        val preset = draft?.presets?.firstOrNull()
        when {
            draft != null && preset != null -> {
                MonoRow(stringResource(R.string.settings_models_preset), value = preset.name.ifEmpty { draft.defaultPreset })
                MonoDivider()
                MonoRow(
                    stringResource(R.string.settings_models_in_use),
                    value = draft.activePreset.ifEmpty { stringResource(R.string.settings_value_off) },
                )
                val removeLabel = stringResource(R.string.settings_delegation_remove)
                preset.referenceModels.forEachIndexed { index, slot ->
                    MonoDivider()
                    val title = stringResource(R.string.settings_models_reference, index + 1)
                    SlotRow(
                        title = title,
                        slot = slot,
                        enabled = canPick,
                        onClick = { models.openPicker(ModelPickTarget.MoaReference(index), slot.provider, slot.model) },
                        modifier = Modifier.testTag("settings-moa-reference-$index"),
                        trailing = {
                            Switch(
                                checked = slot.enabled,
                                onCheckedChange = { on -> models.updateMoaReference(index) { it.copy(enabled = on) } },
                                enabled = !state.saving,
                            )
                            IconButton(onClick = { models.removeMoaReference(index) }, enabled = !state.saving) {
                                Icon(Icons.Filled.Delete, contentDescription = "$removeLabel $title", tint = AngelosTheme.colors.muted)
                            }
                        },
                    )
                }
                MonoDivider()
                MonoActionRow(
                    stringResource(R.string.settings_models_add_reference),
                    onClick = { models.openPicker(ModelPickTarget.MoaReference(preset.referenceModels.size), "", "") },
                    icon = Icons.Filled.Add,
                    enabled = canPick,
                    modifier = Modifier.testTag("settings-moa-add"),
                )
                MonoDivider()
                SlotRow(
                    title = stringResource(R.string.settings_models_aggregator),
                    slot = preset.aggregator,
                    enabled = canPick,
                    onClick = { models.openPicker(ModelPickTarget.MoaAggregator, preset.aggregator.provider, preset.aggregator.model) },
                )
                if (state.moaDirty) {
                    MonoDivider()
                    MonoActionRow(
                        stringResource(if (state.saving) R.string.settings_saving else R.string.settings_models_save_presets),
                        onClick = { models.launchSaveMoaDraft() },
                        icon = Icons.Filled.Check,
                        enabled = !state.saving && state.canSaveMoa,
                        modifier = Modifier.testTag("settings-moa-save"),
                    )
                    MonoDivider()
                    MonoActionRow(stringResource(R.string.settings_discard_changes), onClick = models::discardMoaDraft, destructive = true)
                }
            }
            state.moa?.value != null -> MonoTextRow(stringResource(R.string.settings_models_no_moa), muted = true)
            else -> MonoLoadRow(state.moa?.error) { models.launchLoad(force = true) }
        }
    }
}

@Composable
private fun SlotRow(
    title: String,
    slot: MoaModelSlot,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    trailing: (@Composable () -> Unit)? = null,
) {
    val empty = slot.model.isEmpty()
    MonoRow(
        title = title,
        subtitle = if (empty) stringResource(R.string.settings_models_choose_model) else "${slot.provider} · ${slot.model}",
        subtitleColor = if (empty) AngelosTheme.colors.warning else null,
        chevron = trailing == null,
        enabled = enabled,
        onClick = onClick,
        trailing = trailing,
        modifier = modifier,
    )
}

@Composable
private fun AuxiliaryGroup(model: AppModel, state: SettingsModelsState) {
    val models = model.settings.models
    MonoGroup(header = stringResource(R.string.settings_models_auxiliary), note = stringResource(R.string.settings_models_auxiliary_note)) {
        val auxiliary = state.auxiliary?.value
        if (auxiliary == null) {
            MonoLoadRow(state.auxiliary?.error) { models.launchLoad(force = true) }
        } else {
            auxiliary.tasks.forEachIndexed { index, task ->
                if (index > 0) MonoDivider()
                MonoRow(
                    title = task.label ?: task.task,
                    subtitle = listOfNotNull(auxRoute(task), task.hint?.takeIf { it.isNotEmpty() }).joinToString("\n"),
                    chevron = true,
                    enabled = !state.saving && state.options?.value != null,
                    onClick = {
                        models.openPicker(
                            ModelPickTarget.Auxiliary(task.task, task.label ?: task.task),
                            if (isAutomaticModelProvider(task.provider)) "" else task.provider,
                            task.model,
                        )
                    },
                    modifier = Modifier.testTag(settingsItemTag("aux-${task.task}")),
                )
            }
            if (auxiliary.tasks.isNotEmpty()) {
                MonoDivider()
                MonoActionRow(
                    stringResource(R.string.settings_models_reset_all),
                    onClick = models::requestResetAllAuxiliary,
                    icon = Icons.Filled.Refresh,
                    destructive = true,
                    enabled = !state.saving,
                    modifier = Modifier.testTag("settings-models-reset-aux"),
                )
            }
        }
    }
}

/** What an auxiliary task uses: Automatic (and what that is now), or its provider and model; its reasoning. */
@Composable
private fun auxRoute(task: AuxiliaryTaskAssignment): String {
    var text = if (isAutomaticModelProvider(task.provider)) {
        val effective = task.effective?.takeIf { it.model.isNotEmpty() }
        stringResource(R.string.settings_models_automatic) + (effective?.let { " · ${it.provider} · ${it.model}" } ?: "")
    } else {
        if (task.model.isEmpty()) task.provider else "${task.provider} · ${task.model}"
    }
    task.reasoningEffort?.takeIf { it.isNotEmpty() }?.let { text += " · " + stringResource(R.string.settings_models_reasoning_level, it) }
    return text
}

/**
 * Choose a provider and one of its models, or type one it doesn't list (`AdminModelPicker`). For
 * the main model, its recommended one; for an auxiliary task, its reasoning level, or Automatic.
 */
@Composable
private fun ModelPickerDialog(model: AppModel, pick: ModelPick, state: SettingsModelsState) {
    val models = model.settings.models
    val scope = rememberCoroutineScope()
    var provider by remember(pick) { mutableStateOf(pick.provider) }
    var modelName by remember(pick) { mutableStateOf(pick.model) }
    var search by remember(pick) { mutableStateOf("") }
    var reasoning by remember(pick) { mutableStateOf("keep") }
    var recommending by remember(pick) { mutableStateOf(false) }
    val providers = state.options?.value?.providers.orEmpty()
    val chosen = providers.firstOrNull { it.slug == provider }
    val listed = chosen?.models.orEmpty().filter { search.isBlank() || it.contains(search.trim(), ignoreCase = true) }
    val colors = AngelosTheme.colors
    val target = pick.target

    fun effort(): AuxReasoningUpdate = when (reasoning) {
        "keep" -> AuxReasoningUpdate.Untouched
        "inherit" -> AuxReasoningUpdate.Clear
        else -> AuxReasoningUpdate.Set(reasoning)
    }

    SettingsFormDialog(
        title = when (target) {
            ModelPickTarget.Main -> stringResource(R.string.settings_models_main)
            is ModelPickTarget.Auxiliary -> target.label
            is ModelPickTarget.MoaReference -> stringResource(R.string.settings_models_reference_model)
            ModelPickTarget.MoaAggregator -> stringResource(R.string.settings_models_aggregator)
        },
        confirmLabel = stringResource(R.string.settings_models_use),
        confirmEnabled = provider.isNotBlank() && modelName.isNotBlank(),
        onConfirm = { models.launchApplyPick(pick, provider, modelName, effort()) },
        onDismiss = models::dismissPicker,
        modifier = Modifier.testTag(MODEL_PICKER_TAG),
    ) {
        val providerOptions = providers.map { it.slug to it.name }
            .let { if (provider.isNotEmpty() && it.none { o -> o.first == provider }) it + (provider to provider) else it }
            .let { if (provider.isEmpty()) listOf("" to stringResource(R.string.settings_choose)) + it else it }
        MonoPickerRow(
            stringResource(R.string.settings_delegation_provider),
            selected = provider,
            options = providerOptions,
            onSelect = { provider = it },
            modifier = Modifier.testTag("settings-model-picker-provider"),
        )
        if (chosen != null) {
            if (chosen.authenticated == false) {
                Text(stringResource(R.string.settings_models_not_signed_in), color = colors.warning, style = MaterialTheme.typography.bodyMedium)
            }
            chosen.warning?.takeIf { it.isNotEmpty() }?.let { MonoNote(it) }
        }
        if (target == ModelPickTarget.Main && provider.isNotEmpty()) {
            MonoActionRow(
                stringResource(if (recommending) R.string.settings_models_looking else R.string.settings_models_use_recommended),
                onClick = {
                    recommending = true
                    val slug = provider
                    scope.launch {
                        val suggestion = models.recommendedDefault(slug)
                        if (suggestion != null && provider == slug) modelName = suggestion.model
                        recommending = false
                    }
                },
                icon = Icons.Filled.Star,
                enabled = !recommending,
            )
        }
        OutlinedTextField(
            modelName, { modelName = it },
            label = { Text(stringResource(R.string.settings_delegation_model)) },
            singleLine = true, modifier = Modifier.fillMaxWidth().testTag("settings-model-picker-model"),
        )
        if (chosen != null && chosen.models.size > 8) {
            OutlinedTextField(
                search, { search = it },
                label = { Text(stringResource(R.string.settings_models_search)) },
                singleLine = true, modifier = Modifier.fillMaxWidth(),
            )
        }
        if (listed.isNotEmpty()) {
            MonoGroup {
                listed.take(MAX_LISTED_MODELS).forEachIndexed { index, name ->
                    if (index > 0) MonoDivider()
                    MonoRow(
                        name,
                        selected = name == modelName,
                        onClick = { modelName = name },
                        trailing = if (name == modelName) ({ Icon(Icons.Filled.Check, contentDescription = null, tint = colors.text) }) else null,
                        modifier = Modifier.testTag("settings-model-option-$name"),
                    )
                }
            }
        } else if (chosen != null && search.isBlank()) {
            MonoNote(stringResource(R.string.settings_models_type_name))
        }
        if (target is ModelPickTarget.Auxiliary) {
            MonoPickerRow(
                stringResource(R.string.settings_delegation_reasoning),
                selected = reasoning,
                options = listOf(
                    "keep" to stringResource(R.string.settings_models_keep_as_is),
                    "inherit" to stringResource(R.string.settings_models_main_agents),
                ) + SettingsReasoningLevels.map { it to reasoningLabel(it) },
                onSelect = { reasoning = it },
            )
            MonoActionRow(
                stringResource(R.string.settings_models_use_automatic),
                onClick = { models.launchApplyPick(pick, "auto", "", effort()) },
                icon = Icons.Filled.Refresh,
                modifier = Modifier.testTag("settings-model-picker-automatic"),
            )
            MonoNote(stringResource(R.string.settings_models_automatic_note))
        }
    }
}

/** A provider's list in the picker stops here; the search narrows it. */
private const val MAX_LISTED_MODELS = 60
