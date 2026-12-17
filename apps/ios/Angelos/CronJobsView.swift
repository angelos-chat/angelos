import HermesCore
import SwiftUI

/// A gateway's cron jobs, as desktop's Cron Jobs section lists them: the soonest next run first,
/// each with its state and when it runs next. A job opens its latest runs; its menu runs it now,
/// pauses or resumes it, or deletes it (after asking). Without the jobs themselves (a gateway that
/// reads no REST) the runs it listed show instead, by job. Ported from the Mac sidebar's
/// `CronJobsSection` and `CronJobRows`.
struct CronJobsView: View {
    @Environment(HermesAppModel.self) private var model
    let gatewayId: String

    var body: some View {
        let groups = model.sidebar[gatewayId] ?? []
        let showsProfile = groups.count > 1
        List {
            if let jobs = model.cronJobEntries(gatewayId: gatewayId), !jobs.isEmpty {
                ForEach(jobs) { entry in
                    NavigationLink(value: ChatRoute.cronJob(gatewayId: gatewayId, entryId: entry.id)) {
                        CronJobLabel(entry: entry, showsProfile: showsProfile, busy: model.cronJobsBusy.contains(entry.id))
                    }
                    .contextMenu { CronJobMenuItems(gatewayId: gatewayId, entry: entry) }
                    .swipeActions(edge: .trailing) {
                        Button("Run Now", systemImage: "bolt") {
                            Task { await model.cronJobAction(gatewayId: gatewayId, entry, .runNow) }
                        }
                        .tint(.blue)
                        .disabled(model.cronJobsBusy.contains(entry.id))
                    }
                }
            } else {
                ForEach(CronJobGroup.groups(CronSessionRow.rows(groups))) { job in
                    Section(titled: showsProfile ? "\(job.name) · \(job.profile)" : job.name) {
                        ForEach(job.runs) { row in
                            SessionListRow(gatewayId: gatewayId, profile: row.profile, session: row.session,
                                           title: CronJobGroup.split(row.session.title ?? "").when ?? row.session.title)
                        }
                    }
                }
            }
        }
        .overlay {
            if model.cronJobEntries(gatewayId: gatewayId)?.isEmpty != false, CronSessionRow.rows(groups).isEmpty {
                ContentUnavailableView("No Cron Jobs", systemImage: "clock.arrow.circlepath")
            }
        }
        .navigationTitle("Cron Jobs")
        .refreshable { model.askForCronJobs(gatewayId: gatewayId, force: true) }
        .task(id: model.changeEvents[gatewayId] ?? false) {
            // `cron.changed` refreshes the list; this is desktop's backstop while it shows.
            let interval = LiveSync.cronJobsInterval(changeEvents: model.changeEvents[gatewayId] ?? false)
            while !Task.isCancelled {
                try? await Task.sleep(for: interval)
                if Task.isCancelled { break }
                // In the background or offline there is no one to read for (the reconnect reads).
                guard model.isAppActive, model.isConnected(gatewayId) else { continue }
                model.askForCronJobs(gatewayId: gatewayId, force: true)
            }
        }
    }
}

/// A job's state dot, name and when it runs next.
private struct CronJobLabel: View {
    let entry: CronJobEntry
    let showsProfile: Bool
    let busy: Bool

    var body: some View {
        let job = entry.job
        HStack(spacing: 10) {
            Circle()
                .fill(CronJobState.color(job.state))
                .frame(width: 8, height: 8)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(job.title).lineLimit(1)
                if showsProfile {
                    Text(entry.profile).font(AppFont.caption).foregroundStyle(.secondary)
                }
            }
            Spacer(minLength: 4)
            if busy {
                ProgressView().controlSize(.small)
            } else {
                // A minute's clock keeps "in 3m" current while the list shows.
                TimelineView(.everyMinute) { context in
                    Text(CronSchedule.meta(job, now: context.date))
                        .font(AppFont.footnote.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
            }
        }
        .accessibilityElement(children: .combine)
    }
}

enum CronJobState {
    static func color(_ state: String) -> Color {
        switch state {
        case "paused": .orange
        case "error": .red
        case "completed", "disabled": Color.secondary.opacity(0.5)
        default: AppTheme.accent
        }
    }
}

/// Run Now, Pause or Resume, Delete… (asks first).
private struct CronJobMenuItems: View {
    @Environment(HermesAppModel.self) private var model
    let gatewayId: String
    let entry: CronJobEntry

    var body: some View {
        let job = entry.job
        let busy = model.cronJobsBusy.contains(entry.id)
        let paused = job.state == "paused"
        Button("Run Now", systemImage: "bolt") { act(.runNow) }
            .disabled(busy)
        Button(paused ? "Resume" : "Pause", systemImage: paused ? "play" : "pause") { act(paused ? .resume : .pause) }
            .disabled(busy || job.state == "completed")
        Divider()
        Button("Delete…", systemImage: "trash", role: .destructive) {
            model.requestConfirmation(.deleteCronJob(ProfileScope(gatewayId: gatewayId, profile: entry.profile),
                                                     jobId: job.id, title: job.title))
        }
        .disabled(busy)
    }

    private func act(_ action: CronJobAction) {
        Task { await model.cronJobAction(gatewayId: gatewayId, entry, action) }
    }
}

/// One job: its schedule and state, and its five latest runs. An agent run opens its chat; a
/// script-only run, which has no chat, unfolds its output.
struct CronJobDetailView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @Environment(\.showChat) private var showChat
    let gatewayId: String
    let entryId: String
    @State private var runs: [CronRun]?

    private var entry: CronJobEntry? {
        model.cronJobEntries(gatewayId: gatewayId)?.first { $0.id == entryId }
    }

    var body: some View {
        Group {
            if let entry {
                list(entry)
            } else {
                ContentUnavailableView("Job Gone", systemImage: "clock.badge.xmark",
                                       description: Text("The gateway no longer has this cron job."))
            }
        }
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: entry == nil) { _, gone in
            if gone { dismiss() }
        }
    }

    private func list(_ entry: CronJobEntry) -> some View {
        let job = entry.job
        return List {
            Section {
                LabeledContent("State") {
                    HStack(spacing: 6) {
                        Circle().fill(CronJobState.color(job.state)).frame(width: 8, height: 8)
                        Text(job.state.capitalized)
                    }
                }
                TimelineView(.everyMinute) { context in
                    LabeledContent("Next Run", value: CronSchedule.meta(job, now: context.date))
                }
                if let schedule = job.schedule {
                    LabeledContent("Schedule", value: schedule)
                }
                if let last = CronSchedule.date(job.lastRunAt) {
                    LabeledContent("Last Run") {
                        Text([last.formatted(.dateTime.month(.abbreviated).day().hour().minute()), job.lastStatus]
                            .compactMap { $0 }.joined(separator: " · "))
                    }
                }
                if job.scriptOnly {
                    Text("Script only: its runs have no chat.").foregroundStyle(.secondary)
                }
                if model.sidebar[gatewayId]?.count ?? 0 > 1 {
                    LabeledContent("Profile", value: entry.profile)
                }
            }
            Section(titled: "Latest Runs") {
                if let runs {
                    if runs.isEmpty {
                        Text("No runs yet").foregroundStyle(.secondary)
                    }
                    ForEach(runs) { run in
                        runRow(run, profile: entry.profile)
                    }
                } else {
                    ProgressView()
                }
            }
        }
        .navigationTitle(job.title)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Menu {
                    CronJobMenuItems(gatewayId: gatewayId, entry: entry)
                } label: {
                    Label("Actions", systemImage: "ellipsis")
                }
            }
        }
        .refreshable { await readRuns(entry) }
        // A `cron.changed` or a new run reads again at once; the timer is the backstop.
        .task(id: "\(entry.id)|\(job.lastRunAt ?? "")|\(model.cronChangeTick[gatewayId] ?? 0)|\(model.changeEvents[gatewayId] ?? false)") {
            let interval = LiveSync.cronRunsInterval(changeEvents: model.changeEvents[gatewayId] ?? false)
            while !Task.isCancelled {
                if model.isAppActive { await readRuns(entry) }
                try? await Task.sleep(for: interval)
            }
        }
    }

    private func readRuns(_ entry: CronJobEntry) async {
        if let read = await model.cronJobRuns(gatewayId: gatewayId, profile: entry.profile, jobId: entry.job.id) {
            runs = read
        } else if runs == nil {
            runs = []
        }
    }

    @ViewBuilder
    private func runRow(_ run: CronRun, profile: String) -> some View {
        let when = run.at.map { Date(timeIntervalSince1970: $0).formatted(.dateTime.month(.abbreviated).day().hour().minute()) } ?? "—"
        let failed = run.status == "failed"
        if let sessionId = run.sessionId {
            Button {
                let ref = SessionRef(gatewayId: gatewayId, sessionId: sessionId)
                if let tabId = model.openChat(ref, profile: profile, title: run.title) { showChat?(tabId) }
            } label: {
                HStack {
                    Label(failed ? "\(when) · Failed" : when, systemImage: failed ? "xmark.octagon" : "bubble.left")
                        .foregroundStyle(failed ? Color.red : Color.primary)
                    Spacer()
                    Image(systemName: "chevron.right").font(AppFont.symbol(.footnote, .semibold)).foregroundStyle(.tertiary)
                }
                .contentShape(Rectangle())
            }
            .foregroundStyle(.primary)
            .accessibilityHint("Opens this run's chat")
        } else if let preview = run.preview {
            DisclosureGroup {
                VStack(alignment: .leading, spacing: 6) {
                    if let title = Self.distinctTitle(run.title, preview: preview) {
                        Text(title).font(AppFont.ui(.callout, .semibold))
                    }
                    Text(preview).font(AppFont.mono(.footnote))
                }
                .textSelection(.enabled)
            } label: {
                Label(failed ? "\(when) · Failed" : when, systemImage: failed ? "xmark.octagon" : "doc.plaintext")
                    .foregroundStyle(failed ? Color.red : Color.primary)
            }
        } else {
            Label(failed ? "\(when) · Failed" : "\(when) · No output saved", systemImage: failed ? "xmark.octagon" : "doc.plaintext")
                .foregroundStyle(failed ? Color.red : Color.secondary)
        }
    }

    /// A script run's title, unless it only repeats the start of its output (the gateway often
    /// titles a run with its first words, cut short).
    static func distinctTitle(_ title: String?, preview: String) -> String? {
        guard let title, !title.isEmpty else { return nil }
        func words(_ text: String) -> String { text.split(whereSeparator: \.isWhitespace).joined(separator: " ") }
        var head = words(title)
        while head.hasSuffix("…") || head.hasSuffix(".") { head.removeLast() }
        return words(preview).hasPrefix(head) ? nil : title
    }
}
