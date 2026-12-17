import HermesCore
import SwiftUI

/// Settings ▸ Scheduled jobs (`app/cron`): the profile's scheduled jobs, or every
/// profile's. A job's screen shows its state and latest runs, runs it now, pauses or resumes it,
/// stops a run under way, edits it, and deletes it (after asking). New jobs come from a blank form
/// or a blueprint. While a run is live the list is read every 1.5 s, so Stop shows and settles.
struct AdminCronView: View {
    @Environment(HermesAppModel.self) private var model
    @State private var showsDetail = false
    @State private var creating = false
    @State private var choosingBlueprint = false

    var body: some View {
        let cron = model.settings.cronManage
        AdminListDetail(showsDetail: $showsDetail) {
            list
        } detail: {
            AdminCronJobDetail(jobId: cron.selectedJobId)
        }
        .navigationTitle(SettingsPageId.scheduledJobs.title)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Menu {
                    Button("New Job…", systemImage: "plus") { creating = true }
                    Button("From a Blueprint…", systemImage: "square.grid.2x2") { choosingBlueprint = true }
                        .disabled(cron.blueprints.isEmpty)
                } label: {
                    Label("Add Job", systemImage: "plus")
                }
                .disabled(cron.jobs?.value == nil)
            }
        }
        .adminPane(.cronManage) { await model.loadCronManage() }
        .modifier(AdminCronLivePoll())
        // `cron.changed` re-reads the list quietly.
        .onChange(of: model.cronChangeTick[model.settings.scope?.gatewayId ?? ""] ?? 0) {
            Task { await model.pollCronManageJobs() }
        }
        .sheet(isPresented: $creating) {
            AdminCronJobEditor(original: nil)
        }
        .sheet(isPresented: $choosingBlueprint) {
            AdminBlueprintSheet()
        }
    }

    private var list: some View {
        let cron = model.settings.cronManage
        return List {
            AdminScopeSection()
            Section {
                Toggle("Every Profile's Jobs", isOn: Binding(
                    get: { model.settings.cronManage.showAllProfiles },
                    set: { all in Task { await model.setCronShowsAllProfiles(all) } }
                ))
            }
            AdminBannerSection(error: cron.error, notice: cron.notice)
            Section {
                if cron.jobs?.value != nil {
                    ForEach(cron.filteredJobs, id: \.id) { job in
                        Button {
                            showsDetail = true
                            Task { await model.selectCronManageJob(job.id) }
                        } label: {
                            AdminCronJobRow(
                                job: job,
                                live: cron.runIsLive(job),
                                busy: cron.busyJobIds.contains(job.id),
                                showsProfile: cron.showAllProfiles,
                                selected: job.id == cron.selectedJobId
                            )
                        }
                        .tint(.primary)
                        .swipeActions(edge: .leading) {
                            Button("Run Now", systemImage: "bolt") {
                                Task { await model.performCronManageAction(job: job, action: .runNow) }
                            }
                            .tint(.blue)
                            .disabled(cron.busyJobIds.contains(job.id) || cron.runIsLive(job))
                        }
                    }
                    if cron.filteredJobs.isEmpty {
                        Text(cron.searchQuery.isEmpty ? "No cron jobs yet." : "No jobs match.")
                            .foregroundStyle(.secondary)
                    }
                } else {
                    AdminLoadRow(error: cron.jobs?.error) {
                        Task { await model.loadCronManage(force: true) }
                    }
                }
            } footer: {
                Text("Swipe right on a job to run it now.")
                    .font(AppFont.footnote)
            }
        }
        .searchable(text: Binding(
            get: { model.settings.cronManage.searchQuery },
            set: { model.settings.cronManage.searchQuery = $0 }
        ), prompt: "Search jobs")
        .refreshable { await model.loadCronManage(force: true) }
    }
}

/// While the list or a job shows, a run is live, the app is in front and the gateway is
/// connected, the job list is read every 1.5 s (`keepFollowingLiveCronRuns`); it stops with the
/// last screen, when the app is inactive, or when the gateway disconnects.
private struct AdminCronLivePoll: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.horizontalSizeClass) private var sizeClass
    @State private var counted = false
    var isDetail = false

    func body(content: Content) -> some View {
        let active = !(isDetail && sizeClass == .regular)
        content
            .onAppear { syncCount(active: active) }
            .onChange(of: active) { _, next in syncCount(active: next) }
            .onDisappear { syncCount(active: false) }
            .onChange(of: model.settings.cronManage.pollsLiveRuns) { _, live in
                if active, live { model.keepFollowingLiveCronRuns() }
            }
            // The poll stops with the gateway; once it is back, read the list and follow again.
            .onChange(of: model.settingsWriteScope() != nil) { _, connected in
                if active, connected { Task { await model.resumeFollowingLiveCronRuns() } }
            }
    }

    private func syncCount(active: Bool) {
        guard active != counted else { return }
        counted = active
        if active { model.cronScreenShown() } else { model.cronScreenLeft() }
    }
}

private struct AdminCronJobRow: View {
    @Environment(\.horizontalSizeClass) private var sizeClass
    let job: CronManageJob
    let live: Bool
    let busy: Bool
    let showsProfile: Bool
    let selected: Bool

    var body: some View {
        HStack(spacing: 10) {
            Circle()
                .fill(CronJobState.color(job.state))
                .frame(width: 8, height: 8)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(job.title).lineLimit(1)
                Text(subtitle)
                    .font(AppFont.footnote)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 4)
            if busy || live {
                ProgressView().controlSize(.small)
            } else if sizeClass == .regular && selected {
                Image(systemName: "checkmark").foregroundStyle(AppTheme.accent)
            }
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }

    private var subtitle: String {
        var parts = [job.scheduleDisplay.isEmpty ? job.scheduleExpr : job.scheduleDisplay]
        if live {
            parts.append("Running")
        } else if !job.enabled || CronSchedule.inactive.contains(job.state) {
            parts.append(job.state.capitalized)
        } else if let next = adminDate(job.nextRunAt) {
            parts.append("Next \(next)")
        }
        if showsProfile, let profile = job.profile {
            parts.append(profile)
        }
        return parts.joined(separator: " · ")
    }
}

/// The selected job.
private struct AdminCronJobDetail: View {
    @Environment(HermesAppModel.self) private var model
    let jobId: String?
    @State private var editing: AdminEditedJob?

    var body: some View {
        let cron = model.settings.cronManage
        Group {
            if let job = cron.allJobs.first(where: { $0.id == jobId }) {
                list(job, cron)
            } else if cron.jobs?.value != nil {
                ContentUnavailableView("No Job", systemImage: "clock.arrow.2.circlepath", description: Text("Choose a job, or add one."))
            } else {
                ProgressView()
            }
        }
        .adminPane(.cronManage, isDetail: true)
        .modifier(AdminCronLivePoll(isDetail: true))
        .sheet(item: $editing) { edited in
            AdminCronJobEditor(original: edited.job)
        }
        .adminConfirm(
            cron.pendingDelete,
            title: { "Delete “\($0.title)”?" },
            message: { _ in "The job stops running and goes from the gateway. Its past runs stay." },
            confirm: "Delete Job",
            dismiss: { model.settings.cronManage.pendingDelete = nil },
            action: { job in await model.confirmDeleteCronManageJob(job) }
        )
    }

    private func list(_ job: CronManageJob, _ cron: SettingsCronManageState) -> some View {
        let busy = cron.busyJobIds.contains(job.id)
        let live = cron.runIsLive(job)
        let stopping = cron.stoppingJobIds.contains(job.id)
        let paused = !job.enabled || job.state == "paused"
        return List {
            AdminBannerSection(error: cron.error, notice: cron.notice)
            Section {
                LabeledContent("State") {
                    HStack(spacing: 6) {
                        Circle().fill(CronJobState.color(job.state)).frame(width: 8, height: 8)
                        Text(live ? "Running" : job.state.capitalized)
                    }
                }
                LabeledContent("Schedule", value: job.scheduleDisplay.isEmpty ? job.scheduleExpr : job.scheduleDisplay)
                if let next = adminDate(job.nextRunAt), !paused {
                    LabeledContent("Next Run", value: next)
                }
                if let last = adminDate(job.lastRunAt) {
                    LabeledContent("Last Run", value: [last, job.lastStatus].compactMap { $0 }.joined(separator: " · "))
                }
                LabeledContent("Delivers to", value: job.deliver.isEmpty ? "local" : job.deliver)
                if let jobModel = job.model, !jobModel.isEmpty {
                    LabeledContent("Model", value: [job.provider, jobModel].compactMap { $0 }.joined(separator: " · "))
                }
                if let profile = job.profile, cron.showAllProfiles {
                    LabeledContent("Profile", value: profile)
                }
                if let error = job.lastError, !error.isEmpty {
                    Text(error).foregroundStyle(.red).font(AppFont.footnote)
                }
            }
            Section {
                Button(live ? "Running…" : "Run Now", systemImage: "bolt") {
                    Task { await model.performCronManageAction(job: job, action: .runNow) }
                }
                .disabled(busy || live)
                if live {
                    Button(stopping ? "Stopping…" : "Stop the Run", systemImage: "stop.circle", role: .destructive) {
                        Task { await model.cancelCronManageRun(job: job) }
                    }
                    .disabled(stopping)
                }
                Button(paused ? "Resume" : "Pause", systemImage: paused ? "play" : "pause") {
                    Task { await model.performCronManageAction(job: job, action: paused ? .resume : .pause) }
                }
                .disabled(busy || job.state == "completed")
                Button("Edit…", systemImage: "pencil") { editing = AdminEditedJob(job: job) }
                    .disabled(busy)
                Button("Delete…", systemImage: "trash", role: .destructive) {
                    model.requestDeleteCronManageJob(job)
                }
                .disabled(busy)
            }
            Section(titled: job.noAgent ? "Script" : "Prompt") {
                if let script = job.script, !script.isEmpty {
                    AdminCodeText(text: script)
                }
                if !job.prompt.isEmpty {
                    Text(job.prompt)
                        .font(AppFont.callout)
                        .textSelection(.enabled)
                }
            }
            Section(titled: "Latest Runs") {
                switch cron.runsByJob[job.id] {
                case .loaded(let runs):
                    if runs.isEmpty {
                        Text("No runs yet.").foregroundStyle(.secondary)
                    }
                    ForEach(runs, id: \.id) { run in
                        AdminCronRunRow(run: run, ownerProfile: job.profile)
                    }
                case .failed(let message):
                    AdminLoadRow(error: message) {
                        Task { await model.loadCronManageRuns(jobId: job.id) }
                    }
                case .loading, nil:
                    AdminLoadRow(error: nil) {}
                }
            }
        }
        .navigationTitle(job.title)
        .refreshable {
            await model.pollCronManageJobs()
            await model.loadCronManageRuns(jobId: job.id)
        }
        .task(id: job.id) {
            if cron.runsByJob[job.id] == nil { await model.loadCronManageRuns(jobId: job.id) }
        }
        .onChange(of: job.lastRunAt) {
            Task { await model.loadCronManageRuns(jobId: job.id) }
        }
    }
}

/// One run: when, how it ended, and a script run's output.
private struct AdminCronRunRow: View {
    @Environment(HermesAppModel.self) private var model
    let run: CronRun
    let ownerProfile: String?

    var body: some View {
        let when = run.at.map { Date(timeIntervalSince1970: $0).formatted(.dateTime.month(.abbreviated).day().hour().minute()) } ?? "—"
        let failed = run.status == "failed"
        let label = Label(failed ? "\(when) · Failed" : when, systemImage: failed ? "xmark.octagon" : (run.sessionId == nil ? "doc.plaintext" : "bubble.left"))
            .foregroundStyle(failed ? Color.red : Color.primary)
        if let sessionId = run.sessionId {
            Button {
                guard let scope = model.settingsWriteScope() else { return }
                let ref = SessionRef(gatewayId: scope.gatewayId, sessionId: sessionId)
                if let tab = model.openChat(ref, profile: ownerProfile ?? scope.profile, title: run.title) {
                    model.chatToShow = tab
                }
            } label: {
                label
            }
        } else if let preview = run.preview, !preview.isEmpty {
            DisclosureGroup {
                Text(preview)
                    .font(AppFont.mono(.footnote))
                    .textSelection(.enabled)
            } label: {
                label
            }
        } else {
            VStack(alignment: .leading, spacing: 2) {
                label
                if let title = run.title, !title.isEmpty {
                    Text(title).font(AppFont.footnote).foregroundStyle(.secondary).lineLimit(2)
                }
            }
        }
    }
}

/// A new job, or an edit of one (`cron-job-model.ts`). An edit sends only what changed.
private struct AdminCronJobEditor: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let original: CronManageJob?
    @State private var draft = CronJobDraft()
    @State private var loaded = false

    var body: some View {
        let cron = model.settings.cronManage
        let problem = validateCronEditor(
            prompt: draft.prompt,
            schedule: draft.schedule,
            script: draft.script.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : draft.script,
            noAgent: draft.noAgent
        )
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $draft.name, prompt: Text("Morning briefing"))
                    TextField("Prompt", text: $draft.prompt, prompt: Text("What the agent should do"), axis: .vertical)
                        .lineLimit(3...10)
                }
                Section {
                    TextField("Schedule", text: $draft.schedule, prompt: Text("0 9 * * *"))
                        .font(AppFont.mono(.body))
                        .adminPlainEntry()
                    TextField("Time zone", text: $draft.timezone, prompt: Text("The gateway's"))
                        .adminPlainEntry()
                } header: {
                    Text("Schedule")
                        .font(AppFont.footnote)
                } footer: {
                    Text("A cron expression (minute hour day month weekday), or an interval such as “every 2h”.")
                        .font(AppFont.footnote)
                }
                Section {
                    Picker("Deliver to", selection: $draft.deliver) {
                        ForEach(deliveryOptions(cron.targets, current: draft.deliver), id: \.value) { option in
                            Text(option.label).tag(option.value)
                        }
                    }
                    // A new job's create call takes no failure target (`CronJobCreateInput`): only
                    // an existing job's edit offers it.
                    if original != nil {
                        Picker("On failure", selection: $draft.failureDeliver) {
                            Text("Same place").tag("")
                            ForEach(deliveryOptions(cron.targets, current: draft.failureDeliver), id: \.value) { option in
                                Text(option.label).tag(option.value)
                            }
                        }
                    }
                } header: {
                    Text("Delivery")
                        .font(AppFont.footnote)
                } footer: {
                    Group {
                        if let warning = cronDeliveryTargetWarning(targetId: draft.deliver, targets: cron.targets) {
                            Text(warning).foregroundStyle(.orange)
                        }
                    }
                    .font(AppFont.footnote)
                }
                Section {
                    TextField("Provider", text: $draft.provider, prompt: Text("Profile default"))
                        .adminPlainEntry()
                    TextField("Model", text: $draft.model, prompt: Text("Profile default"))
                        .adminPlainEntry()
                    TextField("Endpoint", text: $draft.baseUrl, prompt: Text("Provider default"))
                        .keyboardType(.URL)
                        .adminPlainEntry()
                } header: {
                    Text("Model")
                        .font(AppFont.footnote)
                }
                Section {
                    TextField("Script", text: $draft.script, prompt: Text("Path on the gateway's host"))
                        .adminPlainEntry()
                    Toggle("Script only, no agent", isOn: $draft.noAgent)
                } header: {
                    Text("Script")
                        .font(AppFont.footnote)
                } footer: {
                    Text("A script runs before the prompt and its output goes to the agent; with no agent, the script's output is the result.")
                        .font(AppFont.footnote)
                }
                Section {
                    Picker("Missed runs", selection: $draft.catchUp) {
                        Text("Gateway default").tag(Bool?.none)
                        Text("Catch up").tag(Optional(true))
                        Text("Skip").tag(Optional(false))
                    }
                    TextField("Repeat", text: $draft.repeatCount, prompt: Text("Forever"))
                        .keyboardType(.numberPad)
                    if original == nil {
                        Toggle("Start paused", isOn: $draft.paused)
                    } else {
                        Toggle("Enabled", isOn: $draft.enabled)
                    }
                }
                if let problem {
                    Section {
                        Text(problem).foregroundStyle(.red)
                    }
                } else if let error = cron.error {
                    Section {
                        Text(error).foregroundStyle(.red)
                    }
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .navigationTitle(original == nil ? "New Job" : "Edit Job")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(original == nil ? "Create" : "Save") { save() }
                        .disabled(problem != nil || cron.saving)
                }
            }
            .onAppear {
                guard !loaded else { return }
                loaded = true
                if let original { draft = CronJobDraft.from(original) }
            }
        }
    }

    private func save() {
        let draft = self.draft
        let original = self.original
        Task {
            let saved: Bool
            if let original {
                saved = await model.updateCronManageJob(original: original, draft: draft)
            } else {
                saved = await model.createCronManageJob(draft)
            }
            if saved { dismiss() }
        }
    }

    /// "local" first, then the gateway's delivery targets, then the current value if it is none
    /// of them.
    private func deliveryOptions(_ targets: [CronDeliveryTarget], current: String) -> [AdminOption] {
        var options = [AdminOption(value: "local", label: "Saved on the gateway")]
        for target in targets where target.id != "local" {
            options.append(AdminOption(value: target.id, label: target.name.isEmpty ? target.id : target.name))
        }
        if !current.isEmpty, !options.contains(where: { $0.value == current }) {
            options.append(AdminOption(value: current, label: current))
        }
        return options
    }
}

/// New Job from a blueprint (`blueprints.tsx`): pick one, fill in its fields.
private struct AdminBlueprintSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let blueprints = model.settings.cronManage.blueprints
        NavigationStack {
            List {
                ForEach(blueprints, id: \.key) { blueprint in
                    NavigationLink {
                        AdminBlueprintForm(blueprint: blueprint) { dismiss() }
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(blueprint.title)
                            if !blueprint.description.isEmpty {
                                Text(blueprint.description)
                                    .font(AppFont.footnote)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(3)
                            }
                        }
                    }
                }
            }
            .overlay {
                if blueprints.isEmpty {
                    ContentUnavailableView("No Blueprints", systemImage: "square.grid.2x2")
                }
            }
            .navigationTitle("Blueprints")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
        }
    }
}

private struct AdminBlueprintForm: View {
    @Environment(HermesAppModel.self) private var model
    let blueprint: CronBlueprint
    let done: () -> Void
    @State private var values: [String: String] = [:]

    var body: some View {
        let cron = model.settings.cronManage
        let missing = AdminCron.missingBlueprintFields(blueprint.fields, values)
        Form {
            if !blueprint.description.isEmpty {
                Section {
                    Text(blueprint.description).foregroundStyle(.secondary)
                }
            }
            Section {
                ForEach(blueprint.fields, id: \.name) { field in
                    AdminBlueprintFieldRow(field: field, value: Binding(
                        get: { values[field.name] ?? "" },
                        set: { values[field.name] = $0 }
                    ))
                }
            }
            if let error = cron.blueprintError {
                Section {
                    Text(error).foregroundStyle(.red)
                }
            }
        }
        .scrollDismissesKeyboard(.interactively)
        .navigationTitle(blueprint.title)
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                Button("Create") {
                    let slots = AdminCron.blueprintValues(blueprint.fields, values)
                    Task {
                        if await model.instantiateCronBlueprint(key: blueprint.key, values: slots) { done() }
                    }
                }
                .disabled(!missing.isEmpty || cron.saving)
            }
        }
        .onAppear {
            if values.isEmpty { values = AdminCron.initialBlueprintValues(blueprint.fields) }
        }
    }
}

private struct AdminBlueprintFieldRow: View {
    let field: CronBlueprintField
    @Binding var value: String

    var body: some View {
        let title = field.label.isEmpty ? field.name : field.label
        VStack(alignment: .leading, spacing: 4) {
            if !field.options.isEmpty && field.strict {
                Picker(title, selection: $value) {
                    if !field.options.contains(value) {
                        Text(value.isEmpty ? "Choose" : value).tag(value)
                    }
                    ForEach(field.options, id: \.self) { option in
                        Text(option).tag(option)
                    }
                }
            } else {
                Text(field.optional ? "\(title) (optional)" : title).font(AppFont.subheadline)
                HStack {
                    TextField(title, text: $value, prompt: Text(field.defaultValue ?? ""), axis: .vertical)
                        .adminPlainEntry()
                    if !field.options.isEmpty {
                        Menu {
                            ForEach(field.options, id: \.self) { option in
                                Button(option) { value = option }
                            }
                        } label: {
                            Label("Choose", systemImage: "chevron.up.chevron.down")
                                .labelStyle(.iconOnly)
                        }
                    }
                }
            }
            if !field.help.isEmpty {
                Text(field.help)
                    .font(AppFont.footnote)
                    .foregroundStyle(.secondary)
            }
        }
    }
}

/// A job the editor opens, for `sheet(item:)`.
private struct AdminEditedJob: Identifiable {
    let job: CronManageJob

    var id: String { job.id }
}
