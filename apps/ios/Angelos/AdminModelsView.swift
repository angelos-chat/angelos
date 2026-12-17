import HermesCore
import SwiftUI

/// Settings ▸ Models (`model-settings.tsx`): the main model, the models the auxiliary tasks
/// use, and the Mixture of Agents slots. Each part loads on its own, so an older gateway without
/// one still shows the rest.
struct AdminModelsView: View {
    @Environment(HermesAppModel.self) private var model
    @State private var picking: AdminModelPick?
    @State private var pendingAssignment: PendingModelAssignment?

    private struct PendingModelAssignment {
        let target: AdminModelPickTarget
        let provider: String
        let modelName: String
        let effort: AuxReasoningUpdate
        let scope: AdminSettingsTarget?
    }

    var body: some View {
        let models = model.settings.models
        List {
            AdminScopeSection()
            AdminBannerSection(error: models.error, notice: models.notice)
            mainSection(models)
            if !models.staleAuxNotice.isEmpty {
                staleSection(models.staleAuxNotice, saving: models.saving)
            }
            auxiliarySection(models)
            AdminMoaSection(picking: $picking)
        }
        .navigationTitle(SettingsPageId.models.title)
        .refreshable { await model.loadSettingsModels(force: true, refresh: true) }
        .adminPane(.models) { await model.loadSettingsModels() }
        .sheet(item: $picking, onDismiss: runPendingAssignment) { pick in
            AdminModelPicker(pick: pick) { target, provider, modelName, effort in
                pendingAssignment = PendingModelAssignment(
                    target: target,
                    provider: provider,
                    modelName: modelName,
                    effort: effort,
                    scope: model.adminSettingsTarget
                )
            }
        }
        .modelSwitchNoticeCard(
            item: models.expensiveConfirmation,
            notice: { $0.notice },
            onCancel: { model.settings.models.expensiveConfirmation = nil },
            onConfirm: { pending in
                model.settings.models.expensiveConfirmation = nil
                Task { _ = await model.confirmExpensiveMainModel(pending) }
            }
        )
        .adminConfirm(
            models.resetAuxConfirmation ? true : nil,
            title: { _ in "Reset Every Auxiliary Task?" },
            message: { _ in "Each auxiliary task goes back to automatic and follows the main model." },
            confirm: "Reset",
            dismiss: { model.settings.models.resetAuxConfirmation = false },
            action: { _ in await model.confirmResetAllAuxiliary() }
        )
    }

    @ViewBuilder
    private func mainSection(_ models: SettingsModelsState) -> some View {
        Section {
            if let info = models.info?.value {
                LabeledContent("Model") { AdminCodeText(text: info.model.isEmpty ? "—" : info.model) }
                LabeledContent("Provider", value: info.provider.isEmpty ? "—" : info.provider)
                if info.effectiveContextLength > 0 {
                    LabeledContent("Context", value: "\(info.effectiveContextLength.formatted()) tokens")
                }
                if let abilities = Self.abilities(info.capabilities) {
                    LabeledContent("Supports", value: abilities)
                }
                Button("Change Model…", systemImage: "arrow.left.arrow.right") {
                    picking = AdminModelPick(target: .main, provider: info.provider, model: info.model)
                }
                .disabled(models.saving || models.options?.value == nil)
            } else {
                AdminLoadRow(error: models.info?.error) {
                    Task { await model.loadSettingsModels(force: true) }
                }
            }
        } header: {
            Text("Main Model")
                .font(AppFont.footnote)
        } footer: {
            Text("New chats on this profile use it. A model the gateway marks expensive asks first.")
                .font(AppFont.footnote)
        }
    }

    private func runPendingAssignment() {
        guard let assignment = pendingAssignment else { return }
        pendingAssignment = nil
        Task {
            guard model.isCurrentAdminTarget(assignment.scope) else { return }
            switch assignment.target {
            case .main:
                await model.assignMainModel(provider: assignment.provider, model: assignment.modelName)
            case .auxiliary(let task, _):
                await model.assignAuxiliaryModel(
                    task: task,
                    provider: assignment.provider,
                    model: assignment.modelName,
                    reasoningEffort: assignment.effort
                )
            case .moaReference(let index):
                if model.moaReference(at: index) != nil {
                    model.updateMoaReference(at: index) { slot in
                        slot.provider = assignment.provider
                        slot.model = assignment.modelName
                    }
                } else {
                    model.addMoaReference(MoaModelSlot(provider: assignment.provider, model: assignment.modelName))
                }
            case .moaAggregator:
                model.updateMoaAggregator { slot in
                    slot.provider = assignment.provider
                    slot.model = assignment.modelName
                }
            }
        }
    }

    private func staleSection(_ pins: [StaleAuxPin], saving: Bool) -> some View {
        Section {
            ForEach(pins, id: \.task) { pin in
                LabeledContent(pin.task, value: "\(pin.provider) · \(pin.model)")
            }
            Button("Reset Every Auxiliary Task…", systemImage: "arrow.counterclockwise", role: .destructive) {
                model.requestResetAllAuxiliary()
            }
            .disabled(saving)
        } header: {
            Text("Pinned to Another Provider")
                .font(AppFont.footnote)
        } footer: {
            Text("These tasks still use a provider other than the main model's. Reset them to follow the main model, or leave them.")
                .font(AppFont.footnote)
        }
    }

    @ViewBuilder
    private func auxiliarySection(_ models: SettingsModelsState) -> some View {
        Section {
            if let auxiliary = models.auxiliary?.value {
                ForEach(auxiliary.tasks, id: \.task) { task in
                    Button {
                        picking = AdminModelPick(
                            target: .auxiliary(task: task.task, label: task.label ?? task.task),
                            provider: Self.isAutomatic(task.provider) ? "" : task.provider,
                            model: task.model
                        )
                    } label: {
                        AdminAuxiliaryRow(task: task)
                    }
                    .tint(.primary)
                    .disabled(models.saving || models.options?.value == nil)
                }
                if !auxiliary.tasks.isEmpty {
                    Button("Reset Every Auxiliary Task…", systemImage: "arrow.counterclockwise", role: .destructive) {
                        model.requestResetAllAuxiliary()
                    }
                    .disabled(models.saving)
                }
            } else {
                AdminLoadRow(error: models.auxiliary?.error) {
                    Task { await model.loadSettingsModels(force: true) }
                }
            }
        } header: {
            Text("Auxiliary Tasks")
                .font(AppFont.footnote)
        } footer: {
            Text("Side jobs such as reading images, compressing context and summarizing pages. Automatic follows the main model.")
                .font(AppFont.footnote)
        }
    }

    static func isAutomatic(_ provider: String) -> Bool {
        let trimmed = provider.trimmingCharacters(in: .whitespaces).lowercased()
        return trimmed.isEmpty || trimmed == "auto" || trimmed == "main"
    }

    private static func abilities(_ capabilities: SettingsModelCapabilities) -> String? {
        var parts: [String] = []
        if capabilities.supportsTools == true { parts.append("Tools") }
        if capabilities.supportsVision == true { parts.append("Images") }
        if capabilities.supportsReasoning == true || capabilities.reasoning == true { parts.append("Reasoning") }
        if capabilities.fast == true { parts.append("Fast") }
        return parts.isEmpty ? nil : parts.joined(separator: ", ")
    }
}

/// One auxiliary task: its name, what it uses, its reasoning level and hint.
private struct AdminAuxiliaryRow: View {
    let task: AuxiliaryTaskAssignment

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(task.label ?? task.task)
            Text(route)
                .font(AppFont.footnote)
                .foregroundStyle(.secondary)
            if let hint = task.hint, !hint.isEmpty {
                Text(hint)
                    .font(AppFont.caption)
                    .foregroundStyle(.tertiary)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var route: String {
        var text: String
        if AdminModelsView.isAutomatic(task.provider) {
            text = "Automatic"
            if let effective = task.effective, !effective.model.isEmpty {
                text += " · \(effective.provider) · \(effective.model)"
            }
        } else {
            text = task.model.isEmpty ? task.provider : "\(task.provider) · \(task.model)"
        }
        if let effort = task.reasoningEffort, !effort.isEmpty {
            text += " · reasoning \(effort)"
        }
        return text
    }
}

/// Mixture of Agents: the default preset's reference models and the aggregator that merges their
/// answers. Saving does not turn MoA on.
private struct AdminMoaSection: View {
    @Environment(HermesAppModel.self) private var model
    @Binding var picking: AdminModelPick?

    var body: some View {
        let models = model.settings.models
        Section {
            if let draft = models.moaDraft, let preset = draft.presets.first {
                LabeledContent("Preset", value: preset.name.isEmpty ? draft.defaultPreset : preset.name)
                LabeledContent("In use", value: draft.activePreset.isEmpty ? "Off" : draft.activePreset)
                ForEach(Array(preset.referenceModels.enumerated()), id: \.offset) { index, slot in
                    HStack {
                        Button {
                            picking = AdminModelPick(target: .moaReference(index: index), provider: slot.provider, model: slot.model)
                        } label: {
                            AdminSlotLabel(title: "Reference \(index + 1)", slot: slot)
                        }
                        .buttonStyle(.borderless)
                        .tint(.primary)
                        .disabled(models.saving || models.options?.value == nil)
                        Toggle("Reference \(index + 1) enabled", isOn: Binding(
                            get: { model.moaReference(at: index)?.enabled ?? false },
                            set: { on in model.updateMoaReference(at: index) { $0.enabled = on } }
                        ))
                        .labelsHidden()
                        .disabled(models.saving)
                    }
                    .swipeActions {
                        Button("Remove", systemImage: "trash", role: .destructive) {
                            model.removeMoaReference(at: index)
                        }
                        .disabled(models.saving)
                    }
                }
                Button("Add Reference Model", systemImage: "plus") {
                    picking = AdminModelPick(target: .moaReference(index: preset.referenceModels.count), provider: "", model: "")
                }
                .disabled(models.saving || models.options?.value == nil)
                Button {
                    picking = AdminModelPick(target: .moaAggregator, provider: preset.aggregator.provider, model: preset.aggregator.model)
                } label: {
                    AdminSlotLabel(title: "Aggregator", slot: preset.aggregator)
                }
                .tint(.primary)
                .disabled(models.saving || models.options?.value == nil)
                if draft != models.moa?.value {
                    Button(models.saving ? "Saving…" : "Save Presets", systemImage: "checkmark.circle") {
                        Task { await model.saveMoaDraft() }
                    }
                    .disabled(models.saving || !models.canSaveMoa)
                    Button("Discard Changes", systemImage: "arrow.uturn.backward", role: .destructive) {
                        model.discardMoaDraftChanges()
                    }
                }
            } else if models.moa?.value != nil {
                Text("This gateway has no Mixture of Agents preset.").foregroundStyle(.secondary)
            } else {
                AdminLoadRow(error: models.moa?.error) {
                    Task { await model.loadSettingsModels(force: true) }
                }
            }
        } header: {
            Text("Mixture of Agents")
                .font(AppFont.footnote)
        } footer: {
            Text("Every slot needs a provider and a model before the presets can be saved. Swipe a reference model to remove it.")
                .font(AppFont.footnote)
        }
    }
}

private struct AdminSlotLabel: View {
    let title: String
    let slot: MoaModelSlot

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title)
            Text(slot.model.isEmpty ? "Choose a model" : "\(slot.provider) · \(slot.model)")
                .font(AppFont.footnote)
                .foregroundStyle(slot.model.isEmpty ? Color.orange : Color.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// What the model picker sets.
enum AdminModelPickTarget: Hashable {
    case main
    case auxiliary(task: String, label: String)
    case moaReference(index: Int)
    case moaAggregator
}

struct AdminModelPick: Identifiable, Hashable {
    let target: AdminModelPickTarget
    let provider: String
    let model: String

    var id: String { "\(target)" }
}

/// Choose a provider and one of its models (or type a model it doesn't list). For an auxiliary
/// task, also its reasoning level, or Automatic to follow the main model.
private struct AdminModelPicker: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let pick: AdminModelPick
    let onAssign: (AdminModelPickTarget, String, String, AuxReasoningUpdate) -> Void
    @State private var provider = ""
    @State private var modelName = ""
    @State private var search = ""
    /// The auxiliary task's reasoning: `keep`, `inherit` or a level.
    @State private var reasoning = "keep"
    @State private var recommending = false

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Picker("Provider", selection: $provider) {
                        if provider.isEmpty {
                            Text("Choose").tag("")
                        }
                        ForEach(providers, id: \.slug) { option in
                            Text(option.name).tag(option.slug)
                        }
                        if !provider.isEmpty, !providers.contains(where: { $0.slug == provider }) {
                            Text(provider).tag(provider)
                        }
                    }
                    if let chosen {
                        if chosen.authenticated == false {
                            Label("Not signed in or no key set for this provider.", systemImage: "exclamationmark.triangle")
                                .foregroundStyle(.orange)
                        }
                        if let warning = chosen.warning, !warning.isEmpty {
                            Text(warning).font(AppFont.footnote).foregroundStyle(.secondary)
                        }
                    }
                    if case .main = pick.target, !provider.isEmpty {
                        Button(recommending ? "Looking…" : "Use the Recommended Model", systemImage: "star") {
                            recommend()
                        }
                        .disabled(recommending)
                    }
                }
                Section {
                    TextField("Model", text: $modelName, prompt: Text("Model name"))
                        .adminPlainEntry()
                    ForEach(listedModels, id: \.self) { name in
                        Button {
                            modelName = name
                        } label: {
                            HStack {
                                Text(name)
                                Spacer()
                                if name == modelName {
                                    Image(systemName: "checkmark").foregroundStyle(AppTheme.accent)
                                }
                            }
                        }
                        .tint(.primary)
                    }
                } header: {
                    Text("Model")
                        .font(AppFont.footnote)
                } footer: {
                    Group {
                        if chosen != nil, listedModels.isEmpty, search.isEmpty {
                            Text("This provider lists no models; type the model's name.")
                        }
                    }
                    .font(AppFont.footnote)
                }
                if case .auxiliary = pick.target {
                    Section(titled: "Reasoning") {
                        Picker("Reasoning", selection: $reasoning) {
                            Text("Keep as Is").tag("keep")
                            Text("Main Agent's").tag("inherit")
                            ForEach(AdminChoices.reasoningLevels, id: \.self) { level in
                                Text(level.capitalized).tag(level)
                            }
                        }
                    }
                    Section {
                        Button("Use Automatic", systemImage: "arrow.triangle.2.circlepath") {
                            assign(provider: "auto", model: "")
                        }
                    } footer: {
                        Text("Automatic follows the main model.")
                            .font(AppFont.footnote)
                    }
                }
            }
            .searchable(text: $search, prompt: "Search models")
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Use") { assign(provider: provider, model: modelName) }
                        .disabled(provider.trimmingCharacters(in: .whitespaces).isEmpty
                            || modelName.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
            .onAppear {
                provider = pick.provider
                modelName = pick.model
            }
        }
    }

    private var title: String {
        switch pick.target {
        case .main: "Main Model"
        case .auxiliary(_, let label): label
        case .moaReference: "Reference Model"
        case .moaAggregator: "Aggregator"
        }
    }

    private var providers: [SettingsModelProvider] {
        model.settings.models.options?.value?.providers ?? []
    }

    private var chosen: SettingsModelProvider? {
        providers.first { $0.slug == provider }
    }

    private var listedModels: [String] {
        let all = chosen?.models ?? []
        let query = search.trimmingCharacters(in: .whitespaces)
        return query.isEmpty ? all : all.filter { $0.localizedCaseInsensitiveContains(query) }
    }

    private func recommend() {
        recommending = true
        let slug = provider
        Task {
            if let suggestion = await model.lookupRecommendedDefault(provider: slug), provider == slug {
                modelName = suggestion.model
            }
            recommending = false
        }
    }

    /// Hand the assignment back to the parent and dismiss; the parent runs it in `.sheet(onDismiss:)`
    /// so an expensive-model confirmation alert presents after the sheet has finished dismissing.
    private func assign(provider rawProvider: String, model rawName: String) {
        let provider = rawProvider.trimmingCharacters(in: .whitespacesAndNewlines)
        let name = rawName.trimmingCharacters(in: .whitespacesAndNewlines)
        let effort: AuxReasoningUpdate = switch reasoning {
        case "keep": .untouched
        case "inherit": .clear
        default: .set(level: reasoning)
        }
        onAssign(pick.target, provider, name, effort)
        dismiss()
    }
}
