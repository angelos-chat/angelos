import Foundation
import HermesCore
import Observation

/// Observable state for Settings -> Cron Jobs & Blueprints (`apps/desktop/src/app/cron/*`).
struct SettingsCronManageState {
    var jobs: LoadState<[CronManageJob]>?
    var targets: [CronDeliveryTarget] = []
    var blueprints: [CronBlueprint] = []
    var selectedJobId: String?
    var searchQuery = ""
    /// When `true`, passes `nil` to query `?profile=all` (`cron.py:116`). Otherwise scoped to `settings.scope`.
    var showAllProfiles = false
    var runsByJob: [String: LoadState<[CronRun]>] = [:]
    /// Job ids whose running execution was asked to stop; clears when reloaded job leaves claimed/running.
    var stoppingJobIds: Set<String> = []
    /// Job ids whose Run Now request is still waiting: the run is live until it answers
    /// (desktop's `triggerStarts`, `index.tsx:332`).
    var triggeringJobIds: Set<String> = []
    var busyJobIds: Set<String> = []
    var pendingDelete: CronManageJob?
    var saving = false
    var blueprintError: String?
    var error: String?
    var notice: String?

    var allJobs: [CronManageJob] {
        jobs?.value ?? []
    }

    var filteredJobs: [CronManageJob] {
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return allJobs }
        return allJobs.filter { job in
            job.title.lowercased().contains(q)
                || (job.name ?? "").lowercased().contains(q)
                || job.prompt.lowercased().contains(q)
                || job.scheduleExpr.lowercased().contains(q)
                || job.deliver.lowercased().contains(q)
        }
    }

    var selectedJob: CronManageJob? {
        guard let selectedJobId else { return filteredJobs.first ?? allJobs.first }
        return allJobs.first { $0.id == selectedJobId } ?? filteredJobs.first ?? allJobs.first
    }

    /// A run is live while the ledger says so or a Run Now still waits (`run-control.ts` `jobRunLive`).
    func runIsLive(_ job: CronManageJob) -> Bool {
        triggeringJobIds.contains(job.id) || cronJobIsLiveRunning(job: job)
    }

    /// Poll the job list while any job's run is live or stopping: `cron.changed` watches only
    /// jobs.json, and the run ledger lives in executions.db (`use-cron-run-stop.ts`).
    var pollsLiveRuns: Bool {
        !stoppingJobIds.isEmpty || !triggeringJobIds.isEmpty || allJobs.contains(where: runIsLive)
    }

    mutating func clearForScopeSwitch() {
        jobs = nil
        targets = []
        blueprints = []
        selectedJobId = nil
        runsByJob = [:]
        stoppingJobIds = []
        triggeringJobIds = []
        busyJobIds = []
        pendingDelete = nil
        saving = false
        blueprintError = nil
        error = nil
        notice = nil
    }
}

/// Editable draft for creating or updating a cron job (`hermes_cli/web_models.py:325-353`).
struct CronJobDraft: Equatable, Sendable {
    var name = ""
    var prompt = ""
    var schedule = "0 9 * * *"
    var deliver = "local"
    var failureDeliver = ""
    var model = ""
    var provider = ""
    var baseUrl = ""
    var script = ""
    var noAgent = false
    var timezone = ""
    /// Tri-state override: `nil` = gateway default, `true` = catch up, `false` = skip missed.
    var catchUp: Bool?
    var repeatCount = ""
    var paused = false
    var enabled = true

    static func from(_ job: CronManageJob) -> CronJobDraft {
        CronJobDraft(
            name: job.name ?? "",
            prompt: job.prompt,
            schedule: job.scheduleExpr,
            deliver: job.deliver.isEmpty ? "local" : job.deliver,
            failureDeliver: job.failureDeliver ?? "",
            model: job.model ?? "",
            provider: job.provider ?? "",
            baseUrl: job.baseUrl ?? "",
            script: job.script ?? "",
            noAgent: job.noAgent,
            timezone: job.timezone ?? "",
            catchUp: job.catchUp,
            repeatCount: job.`repeat` ?? "",
            paused: !job.enabled,
            enabled: job.enabled
        )
    }

    func toCreateInput() -> CronJobCreateInput {
        CronJobCreateInput(
            name: name.trimmedOrNil,
            prompt: prompt,
            schedule: schedule,
            deliver: deliver.trimmedOrNil ?? "local",
            repeat: repeatCount.trimmedOrNil,
            model: model.trimmedOrNil,
            provider: provider.trimmedOrNil,
            baseUrl: baseUrl.trimmedOrNil,
            script: script.trimmedOrNil,
            noAgent: noAgent,
            timezone: timezone.trimmedOrNil,
            catchUp: catchUp,
            paused: paused
        )
    }

    /// Only the fields the user changed. Desktop never resends what an edit didn't touch
    /// (`cron-job-model.ts:137`, `cronEditorUpdates`); a resent `script` re-runs the sandbox check
    /// (`web_server_cron.py:40-56`), which can refuse a plain rename.
    func toUpdatePatch(against original: CronManageJob) -> CronJobUpdatePatch {
        /// An optional override: `(value, clear)`, both empty when unchanged.
        func change(_ next: String?, _ old: String?) -> (String?, Bool) {
            next == old ? (nil, false) : (next, next == nil)
        }
        let nextName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let nextSchedule = schedule.trimmingCharacters(in: .whitespacesAndNewlines)
        let nextDeliver = deliver.trimmedOrNil ?? "local"
        let nextFailure = change(failureDeliver.trimmedOrNil, original.failureDeliver)
        let nextModel = change(model.trimmedOrNil, original.model)
        let nextProvider = change(provider.trimmedOrNil, original.provider)
        let nextBaseUrl = change(baseUrl.trimmedOrNil, original.baseUrl)
        let nextScript = change(script.trimmedOrNil, original.script)
        let nextTimezone = change(timezone.trimmedOrNil, original.timezone)
        let nextRepeat = change(repeatCount.trimmedOrNil, original.`repeat`)
        let catchUpChanged = catchUp != original.catchUp

        return CronJobUpdatePatch(
            name: nextName == (original.name ?? "") ? nil : nextName,
            prompt: prompt == original.prompt ? nil : prompt,
            schedule: nextSchedule == original.scheduleExpr ? nil : nextSchedule,
            deliver: nextDeliver == (original.deliver.isEmpty ? "local" : original.deliver) ? nil : nextDeliver,
            failureDeliver: nextFailure.0,
            clearFailureDeliver: nextFailure.1,
            model: nextModel.0,
            clearModel: nextModel.1,
            provider: nextProvider.0,
            clearProvider: nextProvider.1,
            baseUrl: nextBaseUrl.0,
            clearBaseUrl: nextBaseUrl.1,
            script: nextScript.0,
            clearScript: nextScript.1,
            noAgent: noAgent == original.noAgent ? nil : noAgent,
            timezone: nextTimezone.0,
            clearTimezone: nextTimezone.1,
            catchUp: catchUpChanged ? catchUp : nil,
            clearCatchUp: catchUpChanged && catchUp == nil,
            repeat: nextRepeat.0,
            clearRepeat: nextRepeat.1,
            enabled: enabled == original.enabled ? nil : enabled
        )
    }
}

private extension String {
    var trimmedOrNil: String? {
        let trimmed = trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}

extension HermesAppModel {
    private func cronQueryProfile(_ scope: ProfileScope) -> String? {
        settings.cronManage.showAllProfiles ? nil : scope.profile
    }

    /// The scope a cron write goes to: the current one, only while it is still connected.
    private func cronWriteScope() -> ProfileScope? {
        guard let scope = settingsWriteScope() else {
            settings.cronManage.error = "This gateway is no longer connected."
            return nil
        }
        return scope
    }

    /// Re-read the job list without the loading state (the live-run poll, a Stop) and settle
    /// "Stopping…" once a job leaves claimed/running (`use-cron-run-stop.ts`).
    func pollCronManageJobs() async {
        guard let scope = ensureSettingsScope() else { return }
        let generation = settingsTasks.generation
        let queryProfile = cronQueryProfile(scope)
        guard let jobs = try? await client.cronManageJobs(gatewayId: scope.gatewayId, profile: queryProfile),
              stillSettingsScoped(scope, generation), cronQueryProfile(scope) == queryProfile, !Task.isCancelled
        else { return }
        settings.cronManage.jobs = .loaded(jobs)
        if !settings.cronManage.stoppingJobIds.isEmpty {
            let remaining = cronRemainingStoppingIds(stoppingIds: Array(settings.cronManage.stoppingJobIds), jobs: jobs)
            settings.cronManage.stoppingJobIds = Set(remaining)
        }
    }

    /// Load cron jobs, delivery targets, and blueprints for the current scope (`SettingsCronManagePane`).
    func loadCronManage(force: Bool = false) async {
        guard let scope = ensureSettingsScope() else { return }
        if !force, case .loaded = settings.cronManage.jobs { return }

        let generation = settingsTasks.generation
        let queryProfile = cronQueryProfile(scope)
        if settings.cronManage.jobs == nil || force {
            settings.cronManage.jobs = .loading
        }
        settings.cronManage.error = nil

        do {
            async let jobsTask = client.cronManageJobs(gatewayId: scope.gatewayId, profile: queryProfile)
            async let targetsTask = try? client.cronDeliveryTargets(gatewayId: scope.gatewayId, profile: scope.profile)
            async let blueprintsTask = try? client.cronBlueprints(gatewayId: scope.gatewayId, profile: scope.profile)

            let jobs = try await jobsTask
            let targets = await targetsTask
            let blueprints = await blueprintsTask
            guard stillSettingsScoped(scope, generation), cronQueryProfile(scope) == queryProfile else { return }

            settings.cronManage.jobs = .loaded(jobs)
            if let targets {
                settings.cronManage.targets = targets
            }
            if let blueprints {
                settings.cronManage.blueprints = blueprints
            }
            if let currentId = settings.cronManage.selectedJobId,
               !jobs.contains(where: { $0.id == currentId }) {
                settings.cronManage.selectedJobId = jobs.first?.id
            } else if settings.cronManage.selectedJobId == nil {
                settings.cronManage.selectedJobId = jobs.first?.id
            }
            // Reconcile Stop settle tracking (`useCronRunStop`): clear ids once left claimed/running.
            if !settings.cronManage.stoppingJobIds.isEmpty {
                let remaining = cronRemainingStoppingIds(
                    stoppingIds: Array(settings.cronManage.stoppingJobIds),
                    jobs: jobs
                )
                settings.cronManage.stoppingJobIds = Set(remaining)
            }
            if let selected = settings.cronManage.selectedJob {
                await loadCronManageRuns(jobId: selected.id)
            }
        } catch {
            guard stillSettingsScoped(scope, generation), cronQueryProfile(scope) == queryProfile else { return }
            settings.cronManage.jobs = .failed(error.hermesMessage)
            settings.cronManage.error = error.hermesMessage
        }
    }

    /// Select a job in Cron Manage and load its recent runs.
    func selectCronManageJob(_ jobId: String?) async {
        settings.cronManage.selectedJobId = jobId
        guard let jobId else { return }
        await loadCronManageRuns(jobId: jobId)
    }

    /// Fetch recent run history for one job (`GET /api/cron/jobs/{id}/runs`).
    func loadCronManageRuns(jobId: String, limit: UInt32 = 20) async {
        guard let scope = ensureSettingsScope() else { return }
        let generation = settingsTasks.generation
        let ownerProfile = settings.cronManage.allJobs.first(where: { $0.id == jobId })?.profile ?? scope.profile
        settings.cronManage.runsByJob[jobId] = .loading
        do {
            let runs = try await client.cronJobRuns(
                gatewayId: scope.gatewayId,
                profile: ownerProfile,
                jobId: jobId,
                limit: limit
            )
            guard stillSettingsScoped(scope, generation) else { return }
            settings.cronManage.runsByJob[jobId] = .loaded(runs)
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.cronManage.runsByJob[jobId] = .failed(error.hermesMessage)
        }
    }

    /// Create a cron job (`POST /api/cron/jobs`). Returns `true` on success.
    @discardableResult
    func createCronManageJob(_ draft: CronJobDraft) async -> Bool {
        if let validationError = validateCronEditor(
            prompt: draft.prompt,
            schedule: draft.schedule,
            script: draft.script.trimmedOrNil,
            noAgent: draft.noAgent
        ) {
            settings.cronManage.error = validationError
            return false
        }
        guard let scope = cronWriteScope() else { return false }
        let generation = settingsTasks.generation

        settings.cronManage.saving = true
        settings.cronManage.error = nil
        settings.cronManage.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) { settings.cronManage.saving = false }
        }

        do {
            let created = try await client.cronJobCreate(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                input: draft.toCreateInput()
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.cronManage.selectedJobId = created.id
            settings.cronManage.notice = "Created cron job “\(created.title)”."
            await loadCronManage(force: true)
            await syncSidebarCronJobs(scope)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.cronManage.error = error.hermesMessage
            return false
        }
    }

    /// Update an existing cron job (`PUT /api/cron/jobs/{id}`). Returns `true` on success.
    @discardableResult
    func updateCronManageJob(original: CronManageJob, draft: CronJobDraft) async -> Bool {
        if let validationError = validateCronEditor(
            prompt: draft.prompt,
            schedule: draft.schedule,
            script: draft.script.trimmedOrNil,
            noAgent: draft.noAgent
        ) {
            settings.cronManage.error = validationError
            return false
        }
        guard let scope = cronWriteScope() else { return false }
        let generation = settingsTasks.generation
        let ownerProfile = original.profile ?? scope.profile

        settings.cronManage.saving = true
        settings.cronManage.error = nil
        settings.cronManage.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) { settings.cronManage.saving = false }
        }

        do {
            let updated = try await client.cronJobUpdate(
                gatewayId: scope.gatewayId,
                profile: ownerProfile,
                jobId: original.id,
                patch: draft.toUpdatePatch(against: original)
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.cronManage.notice = "Updated cron job “\(updated.title)”."
            await loadCronManage(force: true)
            await syncSidebarCronJobs(scope)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.cronManage.error = error.hermesMessage
            return false
        }
    }

    /// Instantiate a blueprint into a cron job (`POST /api/cron/blueprints/instantiate`).
    /// Keeps inline `blueprintError` on 422 field validation failures (`blueprints.tsx`).
    @discardableResult
    func instantiateCronBlueprint(key: String, values: [CronBlueprintSlotValue]) async -> Bool {
        guard let scope = cronWriteScope() else { return false }
        let generation = settingsTasks.generation

        settings.cronManage.saving = true
        settings.cronManage.blueprintError = nil
        settings.cronManage.error = nil
        settings.cronManage.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) { settings.cronManage.saving = false }
        }

        do {
            let created = try await client.cronBlueprintInstantiate(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                blueprintKey: key,
                values: values
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.cronManage.selectedJobId = created.id
            settings.cronManage.notice = "Created cron job “\(created.title)” from blueprint."
            await loadCronManage(force: true)
            await syncSidebarCronJobs(scope)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            let clean = cleanBlueprintFieldError(detail: error.hermesMessage)
            settings.cronManage.blueprintError = clean
            settings.cronManage.error = clean
            return false
        }
    }

    /// Perform pause, resume, or run-now on a cron job. Destructive delete goes through confirmation.
    /// Run Now waits for the run (`client.rs` `cron_job_action`); meanwhile the run counts as live,
    /// so Stop shows and the list is polled.
    func performCronManageAction(job: CronManageJob, action: CronJobAction) async {
        guard action != .delete else {
            requestDeleteCronManageJob(job)
            return
        }
        guard let scope = cronWriteScope() else { return }
        let generation = settingsTasks.generation
        let ownerProfile = job.profile ?? scope.profile

        settings.cronManage.busyJobIds.insert(job.id)
        if action == .runNow { settings.cronManage.triggeringJobIds.insert(job.id) }
        settings.cronManage.error = nil
        settings.cronManage.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.cronManage.busyJobIds.remove(job.id)
                if action == .runNow { settings.cronManage.triggeringJobIds.remove(job.id) }
            }
        }

        do {
            _ = try await client.cronJobAction(
                gatewayId: scope.gatewayId,
                profile: ownerProfile,
                jobId: job.id,
                action: action
            )
            guard stillSettingsScoped(scope, generation) else { return }
            await loadCronManage(force: true)
            guard stillSettingsScoped(scope, generation) else { return }
            switch action {
            case .pause: settings.cronManage.notice = "Paused “\(job.title)”."
            case .resume: settings.cronManage.notice = "Resumed “\(job.title)”."
            case .runNow:
                // A run stopped mid-flight already said so through Stop (`index.tsx:587`).
                let after = settings.cronManage.allJobs.first { $0.id == job.id }
                if after?.latestExecution?.status != "cancelled" {
                    settings.cronManage.notice = "Triggered “\(job.title)”."
                }
            case .delete: break
            }
            await syncSidebarCronJobs(scope)
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.cronManage.error = error.hermesMessage
        }
    }

    /// Ask a live cron execution to stop (`POST /api/cron/jobs/{id}/cancel`), holding `stoppingJobIds`
    /// until the reloaded job confirms the execution left `claimed`/`running` (`use-cron-run-stop.ts`).
    func cancelCronManageRun(job: CronManageJob) async {
        guard let scope = cronWriteScope() else { return }
        let generation = settingsTasks.generation
        let ownerProfile = job.profile ?? scope.profile

        settings.cronManage.stoppingJobIds.insert(job.id)
        settings.cronManage.error = nil
        settings.cronManage.notice = nil

        do {
            let outcome = try await client.cronJobCancel(
                gatewayId: scope.gatewayId,
                profile: ownerProfile,
                jobId: job.id
            )
            guard stillSettingsScoped(scope, generation) else { return }
            if outcome.cancelled {
                settings.cronManage.notice = "Stop requested for “\(job.title)”."
            } else {
                settings.cronManage.stoppingJobIds.remove(job.id)
                settings.cronManage.notice = outcome.detail ?? "No active run to stop."
            }
            await pollCronManageJobs()
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.cronManage.stoppingJobIds.remove(job.id)
            settings.cronManage.error = error.hermesMessage
        }
    }

    /// Request confirmation before deleting a cron job (`Owner Decision 2`).
    func requestDeleteCronManageJob(_ job: CronManageJob) {
        settings.cronManage.error = nil
        settings.cronManage.pendingDelete = job
    }

    /// Execute confirmed cron job deletion (`DELETE /api/cron/jobs/{id}`). The dialog passes the job
    /// it showed: its binding clears `pendingDelete` before the button's Task runs.
    func confirmDeleteCronManageJob(_ confirmed: CronManageJob? = nil) async {
        guard let job = confirmed ?? settings.cronManage.pendingDelete else { return }
        settings.cronManage.pendingDelete = nil
        guard let scope = cronWriteScope() else { return }
        let generation = settingsTasks.generation
        let ownerProfile = job.profile ?? scope.profile

        settings.cronManage.busyJobIds.insert(job.id)
        settings.cronManage.error = nil
        settings.cronManage.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) { settings.cronManage.busyJobIds.remove(job.id) }
        }

        do {
            _ = try await client.cronJobAction(
                gatewayId: scope.gatewayId,
                profile: ownerProfile,
                jobId: job.id,
                action: .delete
            )
            guard stillSettingsScoped(scope, generation) else { return }
            if settings.cronManage.selectedJobId == job.id {
                settings.cronManage.selectedJobId = nil
            }
            settings.cronManage.notice = "Deleted cron job “\(job.title)”."
            await loadCronManage(force: true)
            await syncSidebarCronJobs(scope)
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.cronManage.error = error.hermesMessage
        }
    }

    private func syncSidebarCronJobs(_ scope: ProfileScope) async {
        if let jobs = try? await client.cronJobs(gatewayId: scope.gatewayId, profile: scope.profile) {
            cronJobs[scope.gatewayId, default: [:]][scope.profile] = jobs
        }
    }
}
