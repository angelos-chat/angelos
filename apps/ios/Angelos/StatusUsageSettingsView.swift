import HermesCore
import SwiftUI

/// Settings ▸ Status & usage (Android's Command Center without its Curator, which is Memory &
/// curator's): the runtime, logs, usage and host of the gateway profile "Applies to" names, one tab
/// at a time. Host lifecycle, doctor, backup and self-update stay on the gateway host and are
/// listed as such, never offered. Pull down to read the open tab again.
struct AdminStatusUsageView: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let state = model.settings.status
        List {
            Group {
                AdminScopeSection()
                Section {
                    Picker("Show", selection: Binding(
                        get: { model.settings.status.tab },
                        set: { model.selectSettingsStatusTab($0) }
                    )) {
                        ForEach(StatusUsageTab.allCases) { tab in
                            Text(tab.title).tag(tab)
                        }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                }
                switch state.tab {
                case .overview: StatusOverviewSections(load: state.status, retry: reload)
                case .logs: StatusLogsSections()
                case .usage: StatusUsageSections()
                case .system: StatusSystemSections(load: state.system, retry: reload)
                }
            }
            .monoListRows()
        }
        .listStyle(.insetGrouped)
        .monoListBackground()
        .navigationTitle(SettingsPageId.statusAndUsage.title)
        .scrollDismissesKeyboard(.interactively)
        .refreshable { await model.loadSettingsStatus(force: true) }
        .adminPane(.statusAndUsage) { await model.loadSettingsStatus() }
    }

    private func reload() {
        Task { await model.loadSettingsStatus(force: true) }
    }
}

/// A label and the value the gateway sent, which selects as text.
private struct StatusFieldRow: View {
    let field: StatusField

    var body: some View {
        LabeledContent {
            Text(verbatim: field.value)
                .multilineTextAlignment(.trailing)
                .textSelection(.enabled)
        } label: {
            Text(verbatim: field.label)
        }
    }
}

// MARK: - Overview

private struct StatusOverviewSections: View {
    let load: LoadState<GatewayStatusSummary>?
    let retry: () -> Void

    var body: some View {
        if let status = load?.value {
            if let note = StatusUsage.sharedProfileNote(status) {
                Section {
                    Text(verbatim: note)
                }
            }
            Section(titled: "Gateway Runtime") {
                ForEach(StatusUsage.runtimeFields(status)) { field in
                    StatusFieldRow(field: field)
                }
            }
            Section(titled: "Messaging Platforms") {
                if status.platforms.isEmpty {
                    Text("No messaging platforms configured.")
                        .foregroundStyle(AppTheme.muted)
                }
                ForEach(status.platforms, id: \.name) { platform in
                    StatusPlatformRow(platform: platform)
                }
            }
            Section(titled: "Host Actions Omitted (Connector Policy)") {
                ForEach(CommandCenterState.droppedCapabilities) { note in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(verbatim: note.title)
                            .font(AppFont.ui(.body, .medium))
                        Text(verbatim: note.reason)
                            .font(AppFont.footnote)
                            .foregroundStyle(AppTheme.muted)
                    }
                    .accessibilityElement(children: .combine)
                }
            }
        } else {
            Section {
                AdminLoadRow(error: load?.error, retry: retry)
            }
        }
    }
}

/// A messaging platform: its name, what went wrong if it said, and its state (TEXT once connected).
private struct StatusPlatformRow: View {
    let platform: GatewayPlatformStatus

    var body: some View {
        HStack(spacing: 8) {
            Text(verbatim: StatusUsage.platformName(platform.name))
                .font(AppFont.ui(.body, .medium))
            Spacer(minLength: 8)
            if let problem = StatusUsage.platformProblem(platform) {
                Text(verbatim: problem)
                    .font(AppFont.caption)
                    .foregroundStyle(AppTheme.warning)
                    .lineLimit(2)
            }
            Text(verbatim: platform.state)
                .font(AppFont.footnote)
                .foregroundStyle(platform.state == "connected" ? AppTheme.text : AppTheme.muted)
        }
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Logs

/// Which log, at which level, with which text: read on Apply (or Search on the keyboard).
private struct StatusLogsSections: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        @Bindable var model = model
        let logs = model.settings.status.logs
        Section {
            Picker("Log", selection: $model.settings.status.logFile) {
                ForEach(StatusUsage.logFiles, id: \.value) { option in
                    Text(option.label).tag(option.value)
                }
            }
            Picker("Level", selection: $model.settings.status.logLevel) {
                ForEach(StatusUsage.logLevels, id: \.value) { option in
                    Text(option.label).tag(option.value)
                }
            }
            TextField("Filter text…", text: $model.settings.status.logSearch)
                .adminPlainEntry()
                .submitLabel(.search)
                .onSubmit(apply)
            Button("Apply", action: apply)
        }
        if let response = logs?.value {
            Section {
                if let note = StatusUsage.logsNote(response) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(verbatim: note.title)
                            .font(AppFont.headline)
                        Text(verbatim: note.detail)
                            .foregroundStyle(AppTheme.muted)
                    }
                    .accessibilityElement(children: .combine)
                } else {
                    // One block, so a selection can run across lines.
                    Text(verbatim: response.lines.joined(separator: "\n"))
                        .font(AppFont.mono(.caption))
                        .textSelection(.enabled)
                }
            }
        } else {
            Section {
                AdminLoadRow(error: logs?.error, retry: apply)
            }
        }
    }

    private func apply() {
        Task { await model.refreshSettingsStatusLogs() }
    }
}

// MARK: - Usage

private struct StatusUsageSections: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let state = model.settings.status
        Section {
            Picker("Period", selection: Binding(
                get: { model.settings.status.usageDays },
                set: { days in
                    model.settings.status.usageDays = days
                    Task { await model.loadSettingsStatusUsage(days: days, force: true) }
                }
            )) {
                ForEach(StatusUsage.usageWindows, id: \.self) { days in
                    Text("\(days) days").tag(days)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
        }
        if let data = state.usage?.value {
            Section {
                LabeledContent("Sessions", value: "\(data.totals.totalSessions)")
                LabeledContent("API Calls", value: StatusUsage.apiCalls(data.totals))
                LabeledContent("Estimated Cost", value: StatusUsage.money(data.totals.estimatedCost))
                LabeledContent("Actual Cost", value: StatusUsage.money(data.totals.actualCost))
            }
            if !data.byModel.isEmpty {
                Section(titled: "Models") {
                    ForEach(data.byModel, id: \.model) { entry in
                        LabeledContent {
                            Text(verbatim: StatusUsage.modelLine(entry))
                        } label: {
                            Text(verbatim: entry.model)
                                .font(AppFont.mono(.callout))
                        }
                    }
                }
            }
            if !data.tools.isEmpty {
                Section(titled: "Top Tools") {
                    ForEach(data.tools.prefix(StatusUsage.topTools), id: \.tool) { entry in
                        LabeledContent {
                            Text(verbatim: StatusUsage.toolLine(entry))
                        } label: {
                            Text(verbatim: entry.tool)
                                .font(AppFont.mono(.callout))
                        }
                    }
                }
            }
        } else {
            Section {
                AdminLoadRow(error: state.usage?.error) {
                    Task { await model.loadSettingsStatusUsage(days: model.settings.status.usageDays, force: true) }
                }
            }
        }
    }
}

// MARK: - System

private struct StatusSystemSections: View {
    let load: LoadState<GatewaySystemStats>?
    let retry: () -> Void

    var body: some View {
        if let stats = load?.value {
            Section(titled: "Gateway Host") {
                ForEach(StatusUsage.hostFields(stats)) { field in
                    StatusFieldRow(field: field)
                }
            }
            if let memory = stats.memory {
                Section(titled: "Memory") {
                    StatusFieldRow(field: StatusField(
                        label: "Usage",
                        value: StatusUsage.usage(used: memory.used, total: memory.total, percent: memory.percent)
                    ))
                }
            }
            if let disk = stats.disk {
                Section(titled: "Disk") {
                    StatusFieldRow(field: StatusField(
                        label: "Usage",
                        value: StatusUsage.usage(used: disk.used, total: disk.total, percent: disk.percent)
                    ))
                }
            }
            if let process = stats.process {
                Section(titled: "Gateway Server Process") {
                    ForEach(StatusUsage.processFields(process)) { field in
                        StatusFieldRow(field: field)
                    }
                }
            }
        } else {
            Section {
                AdminLoadRow(error: load?.error, retry: retry)
            }
        }
    }
}
