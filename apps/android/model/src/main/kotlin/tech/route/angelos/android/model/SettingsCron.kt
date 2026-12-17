package tech.route.angelos.android.model

import tech.route.angelos.android.core.CronBlueprint
import tech.route.angelos.android.core.CronBlueprintField
import tech.route.angelos.android.core.CronBlueprintSlotValue
import tech.route.angelos.android.core.CronDeliveryTarget
import tech.route.angelos.android.core.CronJobAction
import tech.route.angelos.android.core.CronJobCreateInput
import tech.route.angelos.android.core.CronJobUpdatePatch
import tech.route.angelos.android.core.CronManageJob
import tech.route.angelos.android.core.CronRun
import tech.route.angelos.android.core.cleanBlueprintFieldError
import tech.route.angelos.android.core.cronBlueprintInitialValues
import tech.route.angelos.android.core.cronJobIsLiveRunning
import tech.route.angelos.android.core.cronRemainingStoppingIds
import tech.route.angelos.android.core.validateCronEditor
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/** How often the job list is read while a run is live or stopping (`AdminTiming.cronLivePoll`). */
const val CRON_LIVE_POLL_MS = 1_500L

private fun String.trimmedOrNull(): String? = trim().ifEmpty { null }

/** The job editor (`CronJobDraft`, `hermes_cli/web_models.py:325-353`). */
data class CronJobDraft(
    val name: String = "",
    val prompt: String = "",
    val schedule: String = "0 9 * * *",
    val deliver: String = "local",
    val failureDeliver: String = "",
    val model: String = "",
    val provider: String = "",
    val baseUrl: String = "",
    val script: String = "",
    val noAgent: Boolean = false,
    val timezone: String = "",
    /** `null` follows the gateway; `true` catches missed runs up; `false` skips them. */
    val catchUp: Boolean? = null,
    val repeatCount: String = "",
    val paused: Boolean = false,
    val enabled: Boolean = true,
) {
    /** The core's check: a prompt or a script, and a schedule it can read. */
    val validationError: String? get() = validateCronEditor(prompt, schedule, script.trimmedOrNull(), noAgent)

    fun toCreateInput() = CronJobCreateInput(
        name = name.trimmedOrNull(),
        prompt = prompt,
        schedule = schedule,
        deliver = deliver.trimmedOrNull() ?: "local",
        repeat = repeatCount.trimmedOrNull(),
        model = model.trimmedOrNull(),
        provider = provider.trimmedOrNull(),
        baseUrl = baseUrl.trimmedOrNull(),
        script = script.trimmedOrNull(),
        noAgent = noAgent,
        timezone = timezone.trimmedOrNull(),
        catchUp = catchUp,
        paused = paused,
    )

    /**
     * Only the fields the user changed: desktop never resends what an edit didn't touch
     * (`cronEditorUpdates`); a resent `script` re-runs the sandbox check, which can refuse a rename.
     */
    fun toUpdatePatch(original: CronManageJob): CronJobUpdatePatch {
        /** An optional override: the new value, or a clear when it went empty; neither when unchanged. */
        fun change(next: String?, old: String?): Pair<String?, Boolean> = if (next == old) null to false else next to (next == null)
        val nextName = name.trim()
        val nextSchedule = schedule.trim()
        val nextDeliver = deliver.trimmedOrNull() ?: "local"
        val failure = change(failureDeliver.trimmedOrNull(), original.failureDeliver)
        val model = change(model.trimmedOrNull(), original.model)
        val provider = change(provider.trimmedOrNull(), original.provider)
        val baseUrl = change(baseUrl.trimmedOrNull(), original.baseUrl)
        val script = change(script.trimmedOrNull(), original.script)
        val timezone = change(timezone.trimmedOrNull(), original.timezone)
        val repeat = change(repeatCount.trimmedOrNull(), original.repeat)
        val catchUpChanged = catchUp != original.catchUp
        return CronJobUpdatePatch(
            name = nextName.takeIf { it != original.name.orEmpty() },
            prompt = prompt.takeIf { it != original.prompt },
            schedule = nextSchedule.takeIf { it != original.scheduleExpr },
            deliver = nextDeliver.takeIf { it != original.deliver.ifEmpty { "local" } },
            failureDeliver = failure.first,
            clearFailureDeliver = failure.second,
            model = model.first,
            clearModel = model.second,
            provider = provider.first,
            clearProvider = provider.second,
            baseUrl = baseUrl.first,
            clearBaseUrl = baseUrl.second,
            script = script.first,
            clearScript = script.second,
            noAgent = noAgent.takeIf { it != original.noAgent },
            timezone = timezone.first,
            clearTimezone = timezone.second,
            catchUp = if (catchUpChanged) catchUp else null,
            clearCatchUp = catchUpChanged && catchUp == null,
            repeat = repeat.first,
            clearRepeat = repeat.second,
            enabled = enabled.takeIf { it != original.enabled },
        )
    }

    companion object {
        fun from(job: CronManageJob) = CronJobDraft(
            name = job.name.orEmpty(),
            prompt = job.prompt,
            schedule = job.scheduleExpr,
            deliver = job.deliver.ifEmpty { "local" },
            failureDeliver = job.failureDeliver.orEmpty(),
            model = job.model.orEmpty(),
            provider = job.provider.orEmpty(),
            baseUrl = job.baseUrl.orEmpty(),
            script = job.script.orEmpty(),
            noAgent = job.noAgent,
            timezone = job.timezone.orEmpty(),
            catchUp = job.catchUp,
            repeatCount = job.repeat.orEmpty(),
            paused = !job.enabled,
            enabled = job.enabled,
        )
    }
}

/** A blueprint's fields as the gateway takes them, and those still missing (`AdminCron`). */
object CronBlueprints {
    fun values(fields: List<CronBlueprintField>, values: Map<String, String>): List<CronBlueprintSlotValue> =
        fields.map { CronBlueprintSlotValue(it.name, values[it.name].orEmpty()) }

    fun missing(fields: List<CronBlueprintField>, values: Map<String, String>): List<String> =
        fields.filter { !it.optional && values[it.name].isNullOrBlank() }.map { it.label.ifEmpty { it.name } }

    fun initial(fields: List<CronBlueprintField>): Map<String, String> =
        cronBlueprintInitialValues(fields).associate { it.name to it.value }
}

/** Settings ▸ Scheduled jobs (`SettingsCronManageState`). The job open over the list is the shell's detail. */
data class SettingsCronState(
    val jobs: LoadState<List<CronManageJob>>? = null,
    val targets: List<CronDeliveryTarget> = emptyList(),
    val blueprints: List<CronBlueprint> = emptyList(),
    val searchQuery: String = "",
    /** Every profile's jobs (`?profile=all`), or the scope's only. */
    val showAllProfiles: Boolean = false,
    val runsByJob: Map<String, LoadState<List<CronRun>>> = emptyMap(),
    /** Jobs asked to stop, until the reloaded job leaves claimed/running. */
    val stoppingJobIds: Set<String> = emptySet(),
    /** Jobs whose Run Now still waits: their run is live until it answers. */
    val triggeringJobIds: Set<String> = emptySet(),
    val busyJobIds: Set<String> = emptySet(),
    /** Destructive confirmation (Owner Decision 2). */
    val pendingDelete: CronManageJob? = null,
    val saving: Boolean = false,
    val blueprintError: String? = null,
    val error: String? = null,
    val notice: String? = null,
) {
    val allJobs: List<CronManageJob> get() = jobs?.value.orEmpty()

    val filteredJobs: List<CronManageJob>
        get() {
            val q = searchQuery.trim().lowercase()
            if (q.isEmpty()) return allJobs
            return allJobs.filter {
                it.title.lowercase().contains(q) || it.name.orEmpty().lowercase().contains(q) || it.prompt.lowercase().contains(q) ||
                    it.scheduleExpr.lowercase().contains(q) || it.deliver.lowercase().contains(q)
            }
        }

    /** A run is live while the ledger says so or a Run Now still waits (`jobRunLive`). */
    fun runIsLive(job: CronManageJob): Boolean = job.id in triggeringJobIds || cronJobIsLiveRunning(job)

    /** The list is read again while a run is live or stopping: `cron.changed` doesn't watch the run ledger. */
    val pollsLiveRuns: Boolean
        get() = stoppingJobIds.isNotEmpty() || triggeringJobIds.isNotEmpty() || allJobs.any(::runIsLive)
}

/**
 * The scope's scheduled jobs and blueprints (`HermesAppModel+SettingsCronManage.swift`): create,
 * edit (sending only what changed), from a blueprint, pause, resume, run now, stop a live run,
 * and delete after a confirmation. A change reaches the sidebar's Scheduled section too.
 */
class SettingsCronController internal constructor(private val settings: SettingsController) {
    private val client get() = settings.client
    private val _state = MutableStateFlow(SettingsCronState())
    val state: StateFlow<SettingsCronState> = _state.asStateFlow()

    internal fun clearForScopeSwitch() {
        _state.update { SettingsCronState(showAllProfiles = it.showAllProfiles) }
    }

    private fun queryProfile(scope: ProfileScope): String? = if (_state.value.showAllProfiles) null else scope.profile

    fun setSearchQuery(query: String) = _state.update { it.copy(searchQuery = query) }

    suspend fun load(force: Boolean = false) {
        if (!force && _state.value.jobs is LoadState.Loaded) return
        val scope = settings.ensureScope() ?: run {
            _state.update { it.copy(jobs = LoadState.Failed("Select a gateway profile to see its scheduled jobs.")) }
            return
        }
        val generation = settings.tasks.generation
        val query = queryProfile(scope)
        if (_state.value.jobs == null || force) _state.update { it.copy(jobs = LoadState.Loading) }
        _state.update { it.copy(error = null) }
        try {
            val (jobs, targets, blueprints) = coroutineScope {
                val j = async { client.cronManageJobs(scope.gatewayId, query) }
                val t = async { optional { client.cronDeliveryTargets(scope.gatewayId, scope.profile) } }
                val b = async { optional { client.cronBlueprints(scope.gatewayId, scope.profile) } }
                Triple(j.await(), t.await(), b.await())
            }
            if (!settings.stillScoped(scope, generation) || queryProfile(scope) != query) return
            _state.update {
                it.copy(
                    jobs = LoadState.Loaded(jobs),
                    targets = targets ?: it.targets,
                    blueprints = blueprints ?: it.blueprints,
                    stoppingJobIds = settle(it.stoppingJobIds, jobs),
                )
            }
            settings.shell.value.detail?.let { id -> if (jobs.any { it.id == id }) loadRuns(id) }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (!settings.stillScoped(scope, generation) || queryProfile(scope) != query) return
            val message = e.chatMessage()
            _state.update { it.copy(jobs = LoadState.Failed(message), error = message) }
        }
    }

    fun launchLoad(force: Boolean = false) = settings.launch { load(force) }

    /** Re-read the list quietly (the live-run poll, after Stop) and settle "Stopping…" (`pollCronManageJobs`). */
    suspend fun poll() {
        val scope = settings.writeScope() ?: return
        val generation = settings.tasks.generation
        val query = queryProfile(scope)
        val jobs = optional { client.cronManageJobs(scope.gatewayId, query) } ?: return
        if (!settings.stillScoped(scope, generation) || queryProfile(scope) != query) return
        _state.update { it.copy(jobs = LoadState.Loaded(jobs), stoppingJobIds = settle(it.stoppingJobIds, jobs)) }
    }

    /**
     * Follow a live run (`followLiveCronRuns`): read the list every [intervalMs] while a run is
     * live or stopping and the scope's gateway is connected. The page runs this while it is in
     * front, so it ends when the app leaves the front, the page closes or nothing runs.
     */
    suspend fun followLiveRuns(intervalMs: Long = CRON_LIVE_POLL_MS) {
        while (_state.value.pollsLiveRuns && settings.writeScope() != null) {
            delay(intervalMs)
            if (settings.writeScope() == null) return
            poll()
        }
    }

    private fun settle(stopping: Set<String>, jobs: List<CronManageJob>): Set<String> =
        if (stopping.isEmpty()) stopping else cronRemainingStoppingIds(stopping.toList(), jobs).toSet()

    /** Every profile's jobs, or the scope's only; the list is read again. */
    suspend fun setShowAllProfiles(all: Boolean) {
        if (_state.value.showAllProfiles == all) return
        _state.update { it.copy(showAllProfiles = all) }
        load(force = true)
    }

    fun launchSetShowAllProfiles(all: Boolean) = settings.launch { setShowAllProfiles(all) }

    /** Open a job over the list; the page reads its recent runs as it shows it. */
    fun launchOpen(jobId: String) = settings.openDetail(jobId)

    fun launchLoadRuns(jobId: String) = settings.launch { loadRuns(jobId) }

    /** A job's recent runs (`GET /api/cron/jobs/{id}/runs`), read in its own profile. */
    suspend fun loadRuns(jobId: String, limit: UInt = 20u) {
        val scope = settings.ensureScope() ?: return
        val generation = settings.tasks.generation
        val owner = _state.value.allJobs.firstOrNull { it.id == jobId }?.profile ?: scope.profile
        _state.update { it.copy(runsByJob = it.runsByJob + (jobId to LoadState.Loading)) }
        val result: LoadState<List<CronRun>> = try {
            LoadState.Loaded(client.cronJobRuns(scope.gatewayId, owner, jobId, limit))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            LoadState.Failed(e.chatMessage())
        }
        if (settings.stillScoped(scope, generation)) _state.update { it.copy(runsByJob = it.runsByJob + (jobId to result)) }
    }

    suspend fun create(draft: CronJobDraft): Boolean {
        draft.validationError?.let { problem ->
            _state.update { it.copy(error = problem) }
            return false
        }
        return write { scope, generation ->
            val created = client.cronJobCreate(scope.gatewayId, scope.profile, draft.toCreateInput())
            if (!settings.stillScoped(scope, generation)) return@write false
            _state.update { it.copy(notice = "Created cron job “${created.title}”.") }
            load(force = true)
            settings.chat.syncCronJobs(scope)
            true
        }
    }

    fun launchCreate(draft: CronJobDraft, then: (Boolean) -> Unit) = settings.launch { then(create(draft)) }

    /** Save an edit, sending only what changed, in the job's own profile. */
    suspend fun update(original: CronManageJob, draft: CronJobDraft): Boolean {
        draft.validationError?.let { problem ->
            _state.update { it.copy(error = problem) }
            return false
        }
        return write { scope, generation ->
            val updated = client.cronJobUpdate(scope.gatewayId, original.profile ?: scope.profile, original.id, draft.toUpdatePatch(original))
            if (!settings.stillScoped(scope, generation)) return@write false
            _state.update { it.copy(notice = "Updated cron job “${updated.title}”.") }
            load(force = true)
            settings.chat.syncCronJobs(scope)
            true
        }
    }

    fun launchUpdate(original: CronManageJob, draft: CronJobDraft, then: (Boolean) -> Unit) = settings.launch { then(update(original, draft)) }

    /** A job from a blueprint; a field the gateway refuses shows inline (`blueprintError`). */
    suspend fun instantiate(blueprint: CronBlueprint, values: Map<String, String>): Boolean {
        if (_state.value.saving) return false
        return settings.paneWrite(
            _state,
            start = { it.copy(saving = true, blueprintError = null, error = null, notice = null) },
            end = { it.copy(saving = false) },
            fail = { s, message ->
                val clean = cleanBlueprintFieldError(message)
                s.copy(blueprintError = clean, error = clean)
            },
        ) { scope, generation ->
            val created = client.cronBlueprintInstantiate(scope.gatewayId, scope.profile, blueprint.key, CronBlueprints.values(blueprint.fields, values))
            if (!settings.stillScoped(scope, generation)) return@paneWrite false
            _state.update { it.copy(notice = "Created cron job “${created.title}” from blueprint.") }
            load(force = true)
            settings.chat.syncCronJobs(scope)
            true
        }
    }

    fun launchInstantiate(blueprint: CronBlueprint, values: Map<String, String>, then: (Boolean) -> Unit) =
        settings.launch { then(instantiate(blueprint, values)) }

    fun clearBlueprintError() = _state.update { it.copy(blueprintError = null) }

    /**
     * Pause, resume or run now; Delete asks first instead. Run Now answers when the run is over;
     * meanwhile it counts as live, so Stop shows and the list is polled.
     */
    suspend fun perform(job: CronManageJob, action: CronJobAction) {
        if (action == CronJobAction.DELETE) return requestDelete(job)
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        val generation = settings.tasks.generation
        val runNow = action == CronJobAction.RUN_NOW
        _state.update {
            it.copy(
                busyJobIds = it.busyJobIds + job.id,
                triggeringJobIds = if (runNow) it.triggeringJobIds + job.id else it.triggeringJobIds,
                error = null,
                notice = null,
            )
        }
        try {
            client.cronJobAction(scope.gatewayId, job.profile ?: scope.profile, job.id, action)
            if (!settings.stillScoped(scope, generation)) return
            load(force = true)
            if (!settings.stillScoped(scope, generation)) return
            val notice = when (action) {
                CronJobAction.PAUSE -> "Paused “${job.title}”."
                CronJobAction.RESUME -> "Resumed “${job.title}”."
                // A run stopped mid-flight already said so through Stop.
                else -> "Triggered “${job.title}”.".takeIf {
                    _state.value.allJobs.firstOrNull { j -> j.id == job.id }?.latestExecution?.status != "cancelled"
                }
            }
            notice?.let { n -> _state.update { it.copy(notice = n) } }
            settings.chat.syncCronJobs(scope)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(error = e.chatMessage()) }
        } finally {
            if (settings.stillScoped(scope, generation)) {
                _state.update { it.copy(busyJobIds = it.busyJobIds - job.id, triggeringJobIds = it.triggeringJobIds - job.id) }
            }
        }
    }

    fun launchPerform(job: CronManageJob, action: CronJobAction) = settings.launch { perform(job, action) }

    /** Ask a live run to stop; "Stopping…" holds until the reloaded job leaves claimed/running. */
    suspend fun cancelRun(job: CronManageJob) {
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        val generation = settings.tasks.generation
        _state.update { it.copy(stoppingJobIds = it.stoppingJobIds + job.id, error = null, notice = null) }
        try {
            val outcome = client.cronJobCancel(scope.gatewayId, job.profile ?: scope.profile, job.id)
            if (!settings.stillScoped(scope, generation)) return
            _state.update {
                if (outcome.cancelled) {
                    it.copy(notice = "Stop requested for “${job.title}”.")
                } else {
                    it.copy(stoppingJobIds = it.stoppingJobIds - job.id, notice = outcome.detail ?: "No active run to stop.")
                }
            }
            poll()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (settings.stillScoped(scope, generation)) {
                _state.update { it.copy(stoppingJobIds = it.stoppingJobIds - job.id, error = e.chatMessage()) }
            }
        }
    }

    fun launchCancelRun(job: CronManageJob) = settings.launch { cancelRun(job) }

    fun requestDelete(job: CronManageJob) = _state.update { it.copy(error = null, pendingDelete = job) }

    fun cancelDelete() = _state.update { it.copy(pendingDelete = null) }

    /** The dialog clears the target as it closes, so the confirmed job travels with the call. */
    suspend fun confirmDelete(confirmed: CronManageJob? = null) {
        val job = confirmed ?: _state.value.pendingDelete ?: return
        _state.update { it.copy(pendingDelete = null) }
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        val generation = settings.tasks.generation
        _state.update { it.copy(busyJobIds = it.busyJobIds + job.id, error = null, notice = null) }
        try {
            client.cronJobAction(scope.gatewayId, job.profile ?: scope.profile, job.id, CronJobAction.DELETE)
            if (!settings.stillScoped(scope, generation)) return
            if (settings.shell.value.detail == job.id) settings.closeDetail()
            _state.update { it.copy(notice = "Deleted cron job “${job.title}”.") }
            load(force = true)
            settings.chat.syncCronJobs(scope)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(error = e.chatMessage()) }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(busyJobIds = it.busyJobIds - job.id) }
        }
    }

    fun launchConfirmDelete(job: CronManageJob) = settings.launch { confirmDelete(job) }

    private suspend fun write(work: suspend (ProfileScope, Int) -> Boolean): Boolean {
        if (_state.value.saving) return false
        return settings.paneWrite(
            _state,
            start = { it.copy(saving = true, error = null, notice = null) },
            end = { it.copy(saving = false) },
            fail = { s, message -> s.copy(error = message) },
            work = work,
        )
    }

    private suspend fun <T> optional(call: suspend () -> T): T? = try {
        call()
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        null
    }
}
