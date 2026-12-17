package tech.route.angelos.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.CronBlueprint
import tech.route.angelos.android.core.CronBlueprintField
import tech.route.angelos.android.core.CronDeliveryTarget
import tech.route.angelos.android.core.CronJobAction
import tech.route.angelos.android.core.CronManageJob
import tech.route.angelos.android.core.CronRun
import tech.route.angelos.android.core.cronDeliveryTargetWarning
import tech.route.angelos.android.designsystem.NavigationLayout
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.currentNavigationLayout
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.CronBlueprints
import tech.route.angelos.android.model.CronJobDraft
import tech.route.angelos.android.model.LoadState
import tech.route.angelos.android.model.SettingsCronState

/** Test tag on the job editor's dialog. */
internal const val CRON_EDITOR_TAG = "settings-cron-editor"

/** States with no next run to count down to (`CronSchedule.inactive`). */
private val InactiveStates = setOf("completed", "disabled", "error", "paused")

/**
 * Settings ▸ Scheduled jobs (`AdminCronView`): the scope's jobs (or every profile's), then one over
 * the list with Run now, Stop, Pause or Resume, Edit and Delete (after asking), and its latest
 * runs. New jobs come from the editor or a blueprint. While a run is live and the page is in
 * front, the list is read again every 1.5 s so Stop shows and settles.
 */
@Composable
internal fun SettingsCronPane(model: AppModel, modifier: Modifier = Modifier) {
    val settings = model.settings
    val cron = settings.cron
    val state by cron.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    LaunchedEffect(shell.scope) { cron.load() }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(state.pollsLiveRuns, shell.scope) {
        if (state.pollsLiveRuns) lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) { cron.followLiveRuns() }
    }
    var editing by remember { mutableStateOf<CronManageJob?>(null) }
    var creating by rememberSaveable { mutableStateOf(false) }
    var choosingBlueprint by rememberSaveable { mutableStateOf(false) }

    state.pendingDelete?.let { job ->
        ConfirmDialog(
            title = stringResource(R.string.settings_webhooks_delete_title, job.title),
            message = stringResource(R.string.settings_cron_delete_message),
            confirmLabel = stringResource(R.string.settings_cron_delete_confirm),
            onConfirm = {
                cron.cancelDelete()
                cron.launchConfirmDelete(job)
            },
            onDismiss = cron::cancelDelete,
        )
    }
    if (creating) CronJobEditor(model, state, original = null, onDone = { creating = false })
    editing?.let { job -> CronJobEditor(model, state, original = job, onDone = { editing = null }) }
    if (choosingBlueprint) BlueprintDialog(model, state, onDone = { choosingBlueprint = false })

    Column(modifier) {
        SettingsScopeHeader(state.saving || state.jobs?.isLoading == true) { cron.launchLoad(force = true) }
        if (settings.scopeOptions.isEmpty()) {
            NoConnectedGateway(stringResource(R.string.settings_page_scheduled_jobs))
            return@Column
        }
        val open = shell.detail?.let { id -> state.allJobs.firstOrNull { it.id == id } }
        MonoPage(Modifier.fillMaxSize()) {
            if (open != null) {
                CronJobDetail(model, open, state, onEdit = { editing = it })
            } else {
                CronJobList(model, state, onCreate = { creating = true }, onBlueprint = { choosingBlueprint = true })
            }
        }
    }
}

/** A job's state as a dot (`CronJobState.color`): warning when paused, danger on error, faint when done. */
@Composable
private fun stateColor(state: String): Color {
    val colors = AngelosTheme.colors
    return when (state) {
        "paused" -> colors.warning
        "error" -> colors.danger
        "completed", "disabled" -> colors.faint
        else -> colors.text
    }
}

@Composable
private fun StateDot(state: String) {
    Box(Modifier.size(8.dp).background(stateColor(state), CircleShape))
}

private fun stateWord(state: String): String = state.replaceFirstChar { it.uppercase() }

@Composable
private fun ColumnScope.CronJobList(model: AppModel, state: SettingsCronState, onCreate: () -> Unit, onBlueprint: () -> Unit) {
    val cron = model.settings.cron
    MonoGroup {
        MonoSwitchRow(
            stringResource(R.string.settings_cron_every_profile),
            checked = state.showAllProfiles,
            onCheckedChange = { cron.launchSetShowAllProfiles(it) },
            modifier = Modifier.testTag("settings-cron-all-profiles"),
        )
    }
    MonoBanner(state.error, state.notice)
    if (state.allJobs.size > 1) {
        OutlinedTextField(
            state.searchQuery, cron::setSearchQuery,
            label = { Text(stringResource(R.string.settings_cron_search)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
    }
    MonoGroup(note = stringResource(R.string.settings_cron_note)) {
        if (state.jobs?.value == null) {
            MonoLoadRow(state.jobs?.error) { cron.launchLoad(force = true) }
        } else {
            val running = stringResource(R.string.settings_cron_running)
            state.filteredJobs.forEachIndexed { index, job ->
                if (index > 0) MonoDivider()
                val live = state.runIsLive(job)
                val next = settingsDate(job.nextRunAt)
                val subtitle = buildList {
                    add(job.scheduleDisplay.ifEmpty { job.scheduleExpr })
                    when {
                        live -> add(running)
                        !job.enabled || job.state in InactiveStates -> add(stateWord(job.state))
                        next != null -> add(stringResource(R.string.settings_cron_next, next))
                    }
                    if (state.showAllProfiles) job.profile?.let { add(it) }
                }.joinToString(" · ")
                MonoRow(
                    title = job.title,
                    subtitle = subtitle,
                    chevron = !(live || job.id in state.busyJobIds),
                    onClick = { cron.launchOpen(job.id) },
                    trailing = {
                        if (live || job.id in state.busyJobIds) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                        StateDot(job.state)
                    },
                    modifier = Modifier.testTag(settingsItemTag(job.id)),
                )
            }
            if (state.allJobs.isEmpty()) MonoTextRow(stringResource(R.string.settings_cron_empty), muted = true)
            else if (state.filteredJobs.isEmpty()) MonoTextRow(stringResource(R.string.settings_cron_none_match), muted = true)
            MonoDivider()
            MonoActionRow(
                stringResource(R.string.settings_cron_new),
                onClick = onCreate,
                icon = Icons.Filled.Add,
                enabled = !state.saving,
                modifier = Modifier.testTag("settings-cron-new"),
            )
            MonoDivider()
            MonoActionRow(
                stringResource(R.string.settings_cron_from_blueprint),
                onClick = onBlueprint,
                enabled = !state.saving && state.blueprints.isNotEmpty(),
                modifier = Modifier.testTag("settings-cron-blueprint"),
            )
        }
    }
}

@Composable
private fun ColumnScope.CronJobDetail(model: AppModel, job: CronManageJob, state: SettingsCronState, onEdit: (CronManageJob) -> Unit) {
    val settings = model.settings
    val cron = settings.cron
    val colors = AngelosTheme.colors
    val live = state.runIsLive(job)
    val busy = job.id in state.busyJobIds
    val stopping = job.id in state.stoppingJobIds
    val paused = !job.enabled || job.state == "paused"
    // Its runs are read as it opens, and again when it has run since.
    LaunchedEffect(job.id) { if (state.runsByJob[job.id] == null) cron.loadRuns(job.id) }
    var seenLastRun by remember(job.id) { mutableStateOf(job.lastRunAt) }
    LaunchedEffect(job.lastRunAt) {
        if (job.lastRunAt != seenLastRun) {
            seenLastRun = job.lastRunAt
            cron.loadRuns(job.id)
        }
    }

    if (currentNavigationLayout() != NavigationLayout.BottomBar) {
        MonoBackRow(stringResource(R.string.settings_page_scheduled_jobs), settings::closeDetail)
    }
    Text(job.title, style = MaterialTheme.typography.titleLarge, color = colors.text, modifier = Modifier.padding(horizontal = 6.dp).testTag(SETTINGS_DETAIL_TAG))
    MonoBanner(state.error, state.notice)
    MonoGroup {
        MonoRow(
            stringResource(R.string.settings_cron_state),
            value = if (live) stringResource(R.string.settings_cron_running) else stateWord(job.state),
            trailing = { StateDot(job.state) },
        )
        MonoDivider()
        MonoRow(stringResource(R.string.settings_cron_schedule), value = job.scheduleDisplay.ifEmpty { job.scheduleExpr })
        settingsDate(job.nextRunAt)?.takeIf { !paused }?.let {
            MonoDivider()
            MonoRow(stringResource(R.string.settings_cron_next_run), value = it)
        }
        settingsDate(job.lastRunAt)?.let { last ->
            MonoDivider()
            MonoRow(stringResource(R.string.settings_cron_last_run), value = listOfNotNull(last, job.lastStatus).joinToString(" · "))
        }
        MonoDivider()
        MonoRow(stringResource(R.string.settings_webhooks_delivers_to), value = job.deliver.ifEmpty { "local" }, mono = true)
        job.model?.takeIf { it.isNotEmpty() }?.let { m ->
            MonoDivider()
            MonoRow(stringResource(R.string.settings_delegation_model), value = listOfNotNull(job.provider, m).joinToString(" · "), mono = true)
        }
        if (state.showAllProfiles) job.profile?.let {
            MonoDivider()
            MonoRow(stringResource(R.string.settings_delegation_profile), value = it)
        }
        job.lastError?.takeIf { it.isNotEmpty() }?.let {
            MonoDivider()
            MonoTextRow(it, color = colors.danger)
        }
    }
    MonoGroup {
        MonoActionRow(
            stringResource(if (live) R.string.settings_cron_running_ellipsis else R.string.settings_cron_run_now),
            onClick = { cron.launchPerform(job, CronJobAction.RUN_NOW) },
            icon = Icons.Filled.PlayArrow,
            enabled = !busy && !live,
            modifier = Modifier.testTag("settings-cron-run-now"),
        )
        if (live) {
            MonoDivider()
            MonoActionRow(
                stringResource(if (stopping) R.string.settings_cron_stopping else R.string.settings_cron_stop),
                onClick = { cron.launchCancelRun(job) },
                destructive = true,
                enabled = !stopping,
                modifier = Modifier.testTag("settings-cron-stop"),
            )
        }
        MonoDivider()
        MonoActionRow(
            stringResource(if (paused) R.string.settings_cron_resume else R.string.settings_cron_pause),
            onClick = { cron.launchPerform(job, if (paused) CronJobAction.RESUME else CronJobAction.PAUSE) },
            icon = if (paused) Icons.Filled.PlayArrow else Icons.Filled.Refresh,
            enabled = !busy && job.state != "completed",
            modifier = Modifier.testTag("settings-cron-pause"),
        )
        MonoDivider()
        MonoActionRow(stringResource(R.string.settings_cron_edit), onClick = { onEdit(job) }, icon = Icons.Filled.Edit, enabled = !busy)
        MonoDivider()
        MonoActionRow(
            stringResource(R.string.settings_cron_delete),
            onClick = { cron.requestDelete(job) },
            icon = Icons.Filled.Delete,
            destructive = true,
            enabled = !busy,
            modifier = Modifier.testTag("settings-cron-delete"),
        )
    }
    MonoGroup(header = stringResource(if (job.noAgent) R.string.settings_cron_script else R.string.settings_webhooks_prompt)) {
        job.script?.takeIf { it.isNotEmpty() }?.let { MonoTextRow(it, mono = true, selectable = true) }
        if (job.prompt.isNotEmpty()) MonoTextRow(job.prompt, selectable = true)
    }
    MonoGroup(header = stringResource(R.string.settings_cron_latest_runs)) {
        when (val runs = state.runsByJob[job.id]) {
            is LoadState.Loaded -> {
                if (runs.value.isEmpty()) MonoTextRow(stringResource(R.string.settings_cron_no_runs), muted = true)
                runs.value.forEachIndexed { index, run ->
                    if (index > 0) MonoDivider()
                    CronRunRow(model, run, job.profile)
                }
            }
            is LoadState.Failed -> MonoLoadRow(runs.message) { cron.launchLoadRuns(job.id) }
            else -> MonoLoadRow(null) {}
        }
    }
}

/** One run: when, how it ended; a chat run opens its chat, a script run shows its output. */
@Composable
private fun CronRunRow(model: AppModel, run: CronRun, ownerProfile: String?) {
    val failed = run.status == "failed"
    val whenText = run.at?.let { settingsShortDate((it * 1000).toLong()) } ?: "—"
    val title = if (failed) stringResource(R.string.settings_cron_run_failed, whenText) else whenText
    var expanded by rememberSaveable(run.id) { mutableStateOf(false) }
    val sessionId = run.sessionId
    MonoRow(
        title = title,
        subtitle = if (expanded) run.preview else run.title?.takeIf { it.isNotEmpty() },
        subtitleColor = null,
        chevron = sessionId != null,
        onClick = when {
            sessionId != null -> {
                {
                    model.settings.scope?.let { scope ->
                        model.chat.openSession(scope.gatewayId, sessionId, ownerProfile ?: scope.profile, run.title)
                    }
                }
            }
            !run.preview.isNullOrEmpty() -> ({ expanded = !expanded })
            else -> null
        },
        modifier = Modifier.testTag("settings-cron-run-${run.id}"),
    )
}

/** The delivery choices: this gateway's log, each platform target, and the current one if it is neither. */
@Composable
private fun deliveryOptions(targets: List<CronDeliveryTarget>, current: String): List<Pair<String, String>> {
    val options = mutableListOf("local" to stringResource(R.string.settings_cron_saved_on_gateway))
    for (target in targets) if (target.id != "local") options += target.id to target.name.ifEmpty { target.id }
    if (current.isNotEmpty() && options.none { it.first == current }) options += current to current
    return options
}

/** New Job or Edit Job (`AdminCronJobEditor`); an edit sends only what changed. */
@Composable
private fun CronJobEditor(model: AppModel, state: SettingsCronState, original: CronManageJob?, onDone: () -> Unit) {
    val cron = model.settings.cron
    var draft by remember(original?.id) { mutableStateOf(original?.let(CronJobDraft::from) ?: CronJobDraft()) }
    val problem = draft.validationError
    val colors = AngelosTheme.colors
    SettingsFormDialog(
        title = stringResource(if (original == null) R.string.settings_cron_new_title else R.string.settings_cron_edit_title),
        confirmLabel = stringResource(if (original == null) R.string.settings_webhooks_create else R.string.gateway_save_action),
        confirmEnabled = problem == null && !state.saving,
        onConfirm = {
            if (original == null) cron.launchCreate(draft) { if (it) onDone() } else cron.launchUpdate(original, draft) { if (it) onDone() }
        },
        onDismiss = onDone,
        modifier = Modifier.testTag(CRON_EDITOR_TAG),
    ) {
        OutlinedTextField(
            draft.name, { draft = draft.copy(name = it) },
            label = { Text(stringResource(R.string.settings_webhooks_form_name)) },
            placeholder = { Text(stringResource(R.string.settings_cron_name_placeholder)) },
            singleLine = true, modifier = Modifier.fillMaxWidth().testTag("settings-cron-name"),
        )
        OutlinedTextField(
            draft.prompt, { draft = draft.copy(prompt = it) },
            label = { Text(stringResource(R.string.settings_webhooks_prompt)) },
            placeholder = { Text(stringResource(R.string.settings_cron_prompt_placeholder)) },
            minLines = 3, maxLines = 8, modifier = Modifier.fillMaxWidth().testTag("settings-cron-prompt"),
        )
        OutlinedTextField(
            draft.schedule, { draft = draft.copy(schedule = it) },
            label = { Text(stringResource(R.string.settings_cron_schedule)) }, placeholder = { Text("0 9 * * *") },
            singleLine = true, modifier = Modifier.fillMaxWidth().testTag("settings-cron-schedule"),
        )
        OutlinedTextField(
            draft.timezone, { draft = draft.copy(timezone = it) },
            label = { Text(stringResource(R.string.settings_cron_timezone)) },
            placeholder = { Text(stringResource(R.string.settings_cron_timezone_placeholder)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        MonoNote(stringResource(R.string.settings_cron_schedule_note))
        MonoPickerRow(
            stringResource(R.string.settings_webhooks_form_deliver),
            selected = draft.deliver,
            options = deliveryOptions(state.targets, draft.deliver),
            onSelect = { draft = draft.copy(deliver = it) },
        )
        // A new job's create call takes no failure target: only an edit offers it.
        if (original != null) {
            MonoPickerRow(
                stringResource(R.string.settings_cron_on_failure),
                selected = draft.failureDeliver,
                options = listOf("" to stringResource(R.string.settings_cron_same_place)) + deliveryOptions(state.targets, draft.failureDeliver),
                onSelect = { draft = draft.copy(failureDeliver = it) },
            )
        }
        cronDeliveryTargetWarning(draft.deliver, state.targets)?.let { Text(it, color = colors.warning, style = MaterialTheme.typography.bodySmall) }
        OutlinedTextField(
            draft.provider, { draft = draft.copy(provider = it) },
            label = { Text(stringResource(R.string.settings_delegation_provider)) },
            placeholder = { Text(stringResource(R.string.settings_cron_profile_default)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            draft.model, { draft = draft.copy(model = it) },
            label = { Text(stringResource(R.string.settings_delegation_model)) },
            placeholder = { Text(stringResource(R.string.settings_cron_profile_default)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            draft.baseUrl, { draft = draft.copy(baseUrl = it) },
            label = { Text(stringResource(R.string.settings_delegation_endpoint)) },
            placeholder = { Text(stringResource(R.string.settings_delegation_provider_default)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            draft.script, { draft = draft.copy(script = it) },
            label = { Text(stringResource(R.string.settings_cron_script)) },
            placeholder = { Text(stringResource(R.string.settings_cron_script_placeholder)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        MonoSwitchRow(stringResource(R.string.settings_cron_script_only), checked = draft.noAgent, onCheckedChange = { draft = draft.copy(noAgent = it) })
        MonoNote(stringResource(R.string.settings_cron_script_note))
        MonoPickerRow(
            stringResource(R.string.settings_cron_missed_runs),
            selected = when (draft.catchUp) {
                null -> ""
                true -> "catch"
                false -> "skip"
            },
            options = listOf(
                "" to stringResource(R.string.settings_cron_gateway_default),
                "catch" to stringResource(R.string.settings_cron_catch_up),
                "skip" to stringResource(R.string.settings_cron_skip),
            ),
            onSelect = { v -> draft = draft.copy(catchUp = if (v.isEmpty()) null else v == "catch") },
        )
        OutlinedTextField(
            draft.repeatCount, { draft = draft.copy(repeatCount = it) },
            label = { Text(stringResource(R.string.settings_cron_repeat)) },
            placeholder = { Text(stringResource(R.string.settings_cron_forever)) },
            singleLine = true, modifier = Modifier.fillMaxWidth(),
        )
        if (original == null) {
            MonoSwitchRow(stringResource(R.string.settings_cron_start_paused), checked = draft.paused, onCheckedChange = { draft = draft.copy(paused = it) })
        } else {
            MonoSwitchRow(stringResource(R.string.settings_cron_enabled), checked = draft.enabled, onCheckedChange = { draft = draft.copy(enabled = it) })
        }
        when {
            problem != null -> Text(problem, color = colors.danger)
            state.error != null -> Text(state.error.orEmpty(), color = colors.danger)
        }
    }
}

/** New Job from a blueprint (`AdminBlueprintSheet`): pick one, fill in its fields. */
@Composable
private fun BlueprintDialog(model: AppModel, state: SettingsCronState, onDone: () -> Unit) {
    val cron = model.settings.cron
    var chosen by remember { mutableStateOf<CronBlueprint?>(null) }
    var values by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
    val blueprint = chosen
    val missing = blueprint?.let { CronBlueprints.missing(it.fields, values) }.orEmpty()
    SettingsFormDialog(
        title = blueprint?.title ?: stringResource(R.string.settings_cron_blueprints),
        confirmLabel = stringResource(R.string.settings_webhooks_create),
        confirmEnabled = blueprint != null && missing.isEmpty() && !state.saving,
        onConfirm = { blueprint?.let { b -> cron.launchInstantiate(b, values) { if (it) onDone() } } },
        onDismiss = {
            cron.clearBlueprintError()
            onDone()
        },
        modifier = Modifier.testTag("settings-cron-blueprints"),
    ) {
        if (blueprint == null) {
            if (state.blueprints.isEmpty()) MonoNote(stringResource(R.string.settings_cron_no_blueprints))
            MonoGroup {
                state.blueprints.forEachIndexed { index, b ->
                    if (index > 0) MonoDivider()
                    MonoRow(
                        b.title,
                        subtitle = b.description.takeIf { it.isNotEmpty() },
                        chevron = true,
                        onClick = {
                            values = CronBlueprints.initial(b.fields)
                            chosen = b
                        },
                        modifier = Modifier.testTag("settings-blueprint-${b.key}"),
                    )
                }
            }
        } else {
            if (blueprint.description.isNotEmpty()) MonoNote(blueprint.description)
            for (field in blueprint.fields) {
                BlueprintField(field, values[field.name].orEmpty()) { values = values + (field.name to it) }
            }
            state.blueprintError?.let { Text(it, color = AngelosTheme.colors.danger) }
        }
    }
}

/** One blueprint field: a choice of a strict list, else text with suggestions; its help under it. */
@Composable
private fun BlueprintField(field: CronBlueprintField, value: String, onChange: (String) -> Unit) {
    val title = field.label.ifEmpty { field.name }
    if (field.options.isNotEmpty()) {
        MonoPickerRow(
            title,
            selected = value,
            options = (if (value.isEmpty() || value in field.options) emptyList() else listOf(value to value)) +
                listOfNotNull(("" to stringResource(R.string.settings_choose)).takeIf { value.isEmpty() }) +
                field.options.map { it to it },
            onSelect = onChange,
        )
    }
    if (field.options.isEmpty() || !field.strict) {
        OutlinedTextField(
            value, onChange,
            label = { Text(if (field.optional) stringResource(R.string.settings_cron_optional_field, title) else title) },
            placeholder = field.defaultValue?.let { { Text(it) } },
            modifier = Modifier.fillMaxWidth().testTag("settings-blueprint-field-${field.name}"),
        )
    }
    if (field.help.isNotEmpty()) MonoNote(field.help)
}
