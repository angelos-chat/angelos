import HermesCore
import SwiftUI

/// A bot's routines (desktop's Routines pane, Android's Routines dialog): the cron jobs Hermes Bots
/// tags as the bot's, each with its schedule and when it runs next. A swipe or a long press pauses,
/// resumes or deletes one (Delete asks first); a routine's screen shows the rest. A bot makes
/// routines when asked in its chat.
struct BotRoutinesSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let botId: String
    @State private var deleting: PendingConfirmation?

    var body: some View {
        NavigationStack {
            Group {
                if let bot = model.bot(botId) {
                    content(bot)
                } else {
                    ContentUnavailableView("Bot Gone", systemImage: "person.crop.circle.badge.questionmark",
                                           description: Text("The gateway no longer lists this bot."))
                }
            }
            .navigationTitle(model.bot(botId).map { "\(model.botDisplayName($0))’s Routines" } ?? "Routines")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .routineDeletion($deleting)
        }
        .presentationDetents([.medium, .large])
        .onDisappear { model.clearRoutineError(for: botId) }
    }

    @ViewBuilder
    private func content(_ bot: RosterBot) -> some View {
        let failure = model.bots.routineErrors[bot.id]
        Group {
            switch model.bots.routines[bot.id] {
            case .none, .loading:
                if model.isConnected(bot.gatewayId) {
                    ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ContentUnavailableView("Offline", systemImage: "bolt.horizontal.circle",
                                           description: Text("Reconnect \(bot.gatewayName) to see the routines of \(model.botDisplayName(bot))."))
                }
            case .failed(let message):
                List {
                    RetryRow(message: message) { Task { await model.loadRoutines(bot) } }
                }
            case .loaded(let jobs):
                if jobs.isEmpty, failure == nil {
                    ContentUnavailableView("No Routines", systemImage: "clock.arrow.circlepath",
                                           description: Text("Ask \(model.botDisplayName(bot)) in its chat to do something on a schedule."))
                } else {
                    List {
                        if let failure {
                            Section {
                                Label(failure, systemImage: "exclamationmark.triangle")
                                    .font(AppFont.footnote)
                                    .foregroundStyle(.red)
                            }
                        }
                        if jobs.contains(where: { routineIsLegacyDelegated(job: $0) }) {
                            Section {
                                Label("Some routines were made in an older format and cannot be paused here. Make them again in the bot’s chat if they stop running.",
                                      systemImage: "exclamationmark.triangle")
                                    .font(AppFont.footnote)
                                    .foregroundStyle(.secondary)
                            }
                        }
                        Section {
                            ForEach(jobs) { job in
                                RoutineRow(bot: bot, job: job) { deleting = model.routineDeletion(bot, job: job) }
                            }
                        }
                    }
                }
            }
        }
        // Keyed on the connection too: opened offline, the list loads once the gateway is back.
        .task(id: "\(bot.id)|\(model.isConnected(bot.gatewayId))") {
            if model.isConnected(bot.gatewayId) { await model.loadRoutines(bot) }
        }
        .refreshable {
            model.clearRoutineError(for: bot.id)
            await model.loadRoutines(bot)
        }
    }
}

extension View {
    /// The question before deleting a routine, inside the sheet; yes removes it (`confirm`).
    fileprivate func routineDeletion(_ deleting: Binding<PendingConfirmation?>) -> some View {
        modifier(RoutineDeletionQuestion(deleting: deleting))
    }
}

private struct RoutineDeletionQuestion: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    @Binding var deleting: PendingConfirmation?

    func body(content: Content) -> some View {
        content.alert(deleting?.heading ?? "", isPresented: shown, presenting: deleting) { confirmation in
            Button(confirmation.confirmLabel, role: .destructive) {
                Task { await model.confirm(confirmation) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { confirmation in
            Text(confirmation.message)
        }
    }

    private var shown: Binding<Bool> {
        Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } })
    }
}

/// A routine in the list: its title, schedule and next run, why it is not running (an error, a
/// pause), and whether it is paused. Opens its screen.
private struct RoutineRow: View {
    @Environment(HermesAppModel.self) private var model
    let bot: RosterBot
    let job: RoutineJob
    let delete: () -> Void

    var body: some View {
        let active = BotRules.routineActive(job)
        let legacy = routineIsLegacyDelegated(job: job)
        let busy = model.bots.routinesBusy.contains(job.jobId)
        NavigationLink {
            RoutineDetailView(bot: bot, jobId: job.jobId)
        } label: {
            HStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(routineTitle(job: job))
                        .lineLimit(1)
                    Text(schedule)
                        .font(AppFont.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                    if let issue = BotRules.routineIssue(job) {
                        Label(issue, systemImage: "exclamationmark.triangle")
                            .font(AppFont.caption)
                            .foregroundStyle(.orange)
                            .lineLimit(2)
                    }
                }
                Spacer(minLength: 0)
                if busy {
                    ProgressView().controlSize(.small).accessibilityLabel("Saving")
                } else if !active {
                    Text("Paused")
                        .font(AppFont.ui(.caption2, .semibold))
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1)
                        .background(Color(uiColor: .tertiarySystemFill), in: Capsule())
                        .foregroundStyle(.secondary)
                }
            }
        }
        .swipeActions(edge: .leading) {
            if !legacy, !busy {
                Button(active ? "Pause" : "Resume", systemImage: active ? "pause" : "play") {
                    Task { await model.routineAction(bot.scope, jobId: job.jobId, action: active ? .pause : .resume) }
                }
                .tint(active ? Color.orange : Color.green)
            }
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            if !busy {
                Button("Delete", systemImage: "trash", action: delete)
                    .tint(.red)
            }
        }
        .contextMenu {
            if !legacy {
                Button(active ? "Pause" : "Resume", systemImage: active ? "pause" : "play") {
                    Task { await model.routineAction(bot.scope, jobId: job.jobId, action: active ? .pause : .resume) }
                }
                .disabled(busy)
            }
            Button("Delete…", systemImage: "trash", role: .destructive, action: delete)
                .disabled(busy)
        }
    }

    /// "every day at 9:00 · next in 3h".
    private var schedule: String {
        let next = BotRules.routineNext(job).map { "next \($0)" }
        return [job.schedule.isEmpty ? nil : job.schedule, next].compactMap { $0 }.joined(separator: " · ")
    }
}

/// One routine: on or paused, when it runs and ran, what it asks, where it delivers, and why it is
/// not running; Delete asks first.
private struct RoutineDetailView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let bot: RosterBot
    let jobId: String
    @State private var deleting: PendingConfirmation?

    private var job: RoutineJob? {
        model.bots.routines[bot.id]?.value?.first { $0.jobId == jobId }
    }

    private var failure: String? {
        model.bots.routineErrors[bot.id]
    }

    var body: some View {
        Group {
            if let job {
                form(job)
            } else {
                ContentUnavailableView("Routine Gone", systemImage: "clock.badge.questionmark")
            }
        }
        .navigationTitle(job.map { routineTitle(job: $0) } ?? "Routine")
        .navigationBarTitleDisplayMode(.inline)
        .routineDeletion($deleting)
        .onChange(of: job == nil) { _, gone in
            if gone { dismiss() }
        }
    }

    private func form(_ job: RoutineJob) -> some View {
        let legacy = routineIsLegacyDelegated(job: job)
        let busy = model.bots.routinesBusy.contains(job.jobId)
        return Form {
            if let failure {
                Section {
                    Label(failure, systemImage: "exclamationmark.triangle")
                        .font(AppFont.footnote)
                        .foregroundStyle(.red)
                }
            }
            Section {
                Toggle("On", isOn: Binding(get: { BotRules.routineActive(job) }, set: { on in
                    Task { await model.routineAction(bot.scope, jobId: job.jobId, action: on ? .resume : .pause) }
                }))
                .disabled(legacy || busy)
            } footer: {
                Group {
                    if legacy {
                        Text("Made in an older format: it cannot be paused here. Make it again in the bot’s chat if it stops running.")
                    }
                }
                .font(AppFont.footnote)
            }
            if let issue = BotRules.routineIssue(job) {
                Section {
                    Label(issue, systemImage: "exclamationmark.triangle")
                        .foregroundStyle(.orange)
                }
            }
            Section {
                detail("Schedule", job.schedule)
                detail("Next run", time(job.nextRunAt))
                detail("Last run", time(job.lastRunAt))
                detail("Last status", job.lastStatus)
                detail("Repeats", job.`repeat`)
            }
            if !job.promptPreview.isEmpty {
                Section(titled: "Asks") {
                    Text(job.promptPreview)
                        .font(AppFont.mono(.callout))
                        .textSelection(.enabled)
                }
            }
            Section {
                detail("Delivers to", job.deliver)
                detail("Model", job.model)
                detail("Folder", job.workdir)
            }
            Section {
                Button("Delete Routine…", systemImage: "trash", role: .destructive) {
                    deleting = model.routineDeletion(bot, job: job)
                }
                .disabled(busy)
            }
        }
    }

    @ViewBuilder
    private func detail(_ label: String, _ value: String?) -> some View {
        if let value, !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            LabeledContent(label) {
                Text(value).textSelection(.enabled)
            }
        }
    }

    /// A scheduler time in the user's words ("Dec 3, 2026 at 9:00"), or the gateway's own text.
    private func time(_ iso: String?) -> String? {
        guard let iso, !iso.isEmpty else { return nil }
        return CronSchedule.date(iso)?.formatted(date: .abbreviated, time: .shortened) ?? iso
    }
}
