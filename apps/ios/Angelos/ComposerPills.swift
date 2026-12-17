import HermesCore
import SwiftUI

/// The pills on top of the message box (Mac `PromptInputBar`, Android `ComposerPills`): a new
/// chat's profile, the model, the reasoning effort with fast mode, the approval mode, and the
/// context in use.
struct ComposerPills: View {
    let tab: HermesAppModel.ChatTab

    var body: some View {
        HStack(spacing: 6) {
            if tab.sessionId == nil {
                ProfilePill(tab: tab)
            }
            if let ref = tab.ref {
                ModelPill(ref: ref, tabId: tab.id)
                EffortPill(ref: ref, tabId: tab.id)
                ApprovalModePill(ref: ref, tabId: tab.id)
                ContextPill(ref: ref, scope: ProfileScope(gatewayId: tab.gatewayId, profile: tab.profile))
            } else {
                DraftModelPill(tab: tab)
                DraftEffortPill(tab: tab)
            }
        }
    }
}

/// A capsule with an icon and a short text; `menu` adds the small chevron of a choice.
struct Pill: View {
    let text: String
    let systemImage: String
    var tint: Color = AppTheme.muted
    var menu = true

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: systemImage)
            Text(text).lineLimit(1)
            if menu {
                Image(systemName: "chevron.down").font(AppFont.symbol(size: 8, weight: .bold)).foregroundStyle(AppTheme.faint)
            }
        }
        .font(AppFont.caption)
        .foregroundStyle(tint)
        .padding(.horizontal, 9)
        .padding(.vertical, 5)
        .background(AppTheme.surfaceAlt, in: Capsule())
        .fixedSize()
    }
}

// MARK: - Profile

extension HermesAppModel {
    /// What a profile is called on screen: the default profile is Hermes; others use their
    /// display name when the gateway gives one, else the name title-cased as the bot row has it.
    func profileLabel(_ name: String, gatewayId: String) -> String {
        if name.isEmpty || name == Self.defaultProfile { return "Hermes" }
        let summary = profiles(for: gatewayId).first { $0.name == name }
        if summary?.isDefault == true { return "Hermes" }
        let display = summary?.displayName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return display.isEmpty ? BotRules.titleCase(name) : display
    }
}

/// The profile a new chat's session is created in; gone once the first message makes it.
private struct ProfilePill: View {
    @Environment(HermesAppModel.self) private var model
    let tab: HermesAppModel.ChatTab

    var body: some View {
        let staged = !(model.attachments[tab.id] ?? []).isEmpty
        Menu {
            ForEach(model.profiles(for: tab.gatewayId), id: \.name) { profile in
                Button {
                    model.setDraftProfile(profile.name, tabId: tab.id)
                } label: {
                    if profile.name == tab.profile {
                        Label(model.profileLabel(profile.name, gatewayId: tab.gatewayId), systemImage: "checkmark")
                    } else {
                        Text(model.profileLabel(profile.name, gatewayId: tab.gatewayId))
                    }
                }
            }
        } label: {
            Pill(text: model.profileLabel(tab.profile, gatewayId: tab.gatewayId), systemImage: "person.crop.square")
        }
        // Staged files belong to this profile's session: the choice waits until they go.
        .disabled(staged)
        .accessibilityLabel("Profile: \(model.profileLabel(tab.profile, gatewayId: tab.gatewayId))")
    }
}

// MARK: - Model

/// The model of a session (`model.options`, `session.mutate`).
private struct ModelPill: View {
    @Environment(HermesAppModel.self) private var model
    let ref: SessionRef
    let tabId: HermesAppModel.ChatTab.ID
    @State private var isPresented = false

    var body: some View {
        // With what was picked while the chat loads over it (§3o.C).
        let info = model.shownInfo(ref, in: tabId)
        Button {
            open()
        } label: {
            Pill(text: info.model ?? "Model", systemImage: "cpu")
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Model: \(info.model ?? "default")")
        .onChange(of: model.modelPickerRequest, initial: true) { _, request in
            // `/model` typed in this chat.
            guard request == tabId else { return }
            model.modelPickerRequest = nil
            open()
        }
        .sheet(isPresented: $isPresented) {
            ModelPickerView(
                gatewayId: ref.gatewayId,
                currentModel: info.model,
                currentProvider: info.provider,
                onModel: { name, provider in Task { await model.pickModel(name, provider: provider, in: tabId) } }
            )
        }
    }

    private func open() {
        isPresented = true
        // A bot's placeholder has no chat yet: its profile's models.
        let placeholder = ref.sessionId.isEmpty
        Task {
            await model.loadModelOptions(gatewayId: ref.gatewayId, sessionId: placeholder ? nil : ref.sessionId,
                                         profile: placeholder ? model.tab(tabId)?.profile : nil)
        }
    }
}

/// The same picker for a new chat, before its session exists: the choice is kept on the tab and
/// sent with `session.create`. Until something is picked it names the gateway's default model.
private struct DraftModelPill: View {
    @Environment(HermesAppModel.self) private var model
    let tab: HermesAppModel.ChatTab
    @State private var isPresented = false

    var body: some View {
        let defaults = model.modelOptions[tab.gatewayId]
        Button {
            open()
        } label: {
            Pill(text: tab.draft.model ?? defaults?.model ?? "Model", systemImage: "cpu")
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Model: \(tab.draft.model ?? defaults?.model ?? "default")")
        .onChange(of: model.modelPickerRequest, initial: true) { _, request in
            guard request == tab.id else { return }
            model.modelPickerRequest = nil
            open()
        }
        .task(id: "\(tab.gatewayId)/\(tab.profile)") {
            // The list is kept per gateway, so it may still name another chat's model: read the
            // gateway's default for this profile.
            await model.loadModelOptions(gatewayId: tab.gatewayId, sessionId: nil, profile: tab.profile)
        }
        .sheet(isPresented: $isPresented) {
            ModelPickerView(
                gatewayId: tab.gatewayId,
                currentModel: tab.draft.model ?? defaults?.model,
                currentProvider: tab.draft.provider ?? defaults?.provider,
                onModel: { name, provider in model.setDraftModel(tab.id, model: name, provider: provider) }
            )
        }
    }

    private func open() {
        isPresented = true
        Task { await model.loadModelOptions(gatewayId: tab.gatewayId, sessionId: nil, profile: tab.profile) }
    }
}

/// The gateway's models by provider, with search. Picking a model closes it. With Nous Research's
/// models hidden on this device (Settings) their provider is left out, and the list says so when
/// that hides the chat's own model or every model.
struct ModelPickerView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let gatewayId: String
    let currentModel: String?
    /// The current model's provider; nil until the chat names one (the gateway's current one then).
    let currentProvider: String?
    let onModel: (String, String?) -> Void
    @State private var query = ""
    /// Why the list did not come; the app's alert cannot show over this sheet.
    @State private var failure: String?

    var body: some View {
        NavigationStack {
            List {
                if let options = model.modelOptions[gatewayId] {
                    modelSections(options)
                } else if let failure {
                    Text(failure).foregroundStyle(.red)
                } else {
                    ProgressView().frame(maxWidth: .infinity)
                }
            }
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search models")
            .navigationTitle("Model")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
        .presentationDetents([.medium, .large])
        .onChange(of: model.lastError) { _, error in
            // The list's own failure: say it here and take it off the app's alert.
            guard let error, model.modelOptions[gatewayId] == nil else { return }
            failure = error
            model.lastError = nil
        }
    }

    /// The models matching the search, a section per provider (`ModelOptions.pickerSections`).
    @ViewBuilder
    private func modelSections(_ options: ModelOptions) -> some View {
        let hidingNous = model.hidesNousModels
        let sections = options.pickerSections(matching: query, hidingNous: hidingNous)
        let searching = !query.trimmingCharacters(in: .whitespaces).isEmpty
        // The chat's own model went with its provider: say so rather than show no checkmark.
        if let currentModel, options.hidesCurrentModel(provider: currentProvider, hidingNous: hidingNous) {
            Section {
                Text("This chat uses \(currentModel), a Nous Research model that is hidden in this list. Pick another model to switch.")
                    .font(AppFont.footnote)
                    .foregroundStyle(AppTheme.muted)
            }
        }
        if sections.isEmpty, hidingNous, !searching, options.nousModelCount > 0 {
            // Nothing else is offered: say why, with the way back that needs no trip to Settings.
            Section {
                Text("Every model on this gateway is from Nous Research, which is hidden on this device.")
                    .foregroundStyle(AppTheme.muted)
                Button("Show Nous Research Models") { model.setHidesNousModels(false) }
            }
        } else if sections.isEmpty, searching {
            Section {
                Text("No models match “\(query)”.")
                    .foregroundStyle(AppTheme.muted)
            }
        }
        ForEach(sections) { section in
            Section {
                ForEach(section.models, id: \.self) { name in
                    Button {
                        onModel(name, section.provider.slug)
                        dismiss()
                    } label: {
                        HStack {
                            Text(name).foregroundStyle(.primary)
                            Spacer()
                            if name == currentModel, currentProvider == nil || currentProvider == section.provider.slug {
                                Image(systemName: "checkmark").foregroundStyle(AppTheme.accent)
                            }
                        }
                    }
                    .tint(.primary)
                    .disabled(section.provider.authenticated == false)
                }
            } header: {
                Text(section.provider.name)
                    .font(AppFont.footnote)
            } footer: {
                Group {
                    if let warning = section.provider.warning {
                        Text(warning).foregroundStyle(AppTheme.warning)
                    }
                }
                .font(AppFont.footnote)
            }
        }
    }
}

// MARK: - Reasoning effort

/// Reasoning effort and fast mode for a session (`session.mutate`): a menu beside the model, as
/// on the Mac and Android.
private struct EffortPill: View {
    @Environment(HermesAppModel.self) private var model
    let ref: SessionRef
    let tabId: HermesAppModel.ChatTab.ID

    var body: some View {
        let info = model.shownInfo(ref, in: tabId)
        EffortMenu(
            effort: info.reasoningEffort ?? "",
            choices: ReasoningEffort.levels,
            fast: info.fast == true,
            onEffort: { effort in Task { await model.pickReasoning(effort, in: tabId) } },
            onFast: { enabled in Task { await model.pickFast(enabled, in: tabId) } }
        )
    }
}

/// The same menu for a new chat, before its session exists: the choice is kept on the tab and
/// sent with `session.create`. "Default" leaves the effort to the gateway.
private struct DraftEffortPill: View {
    @Environment(HermesAppModel.self) private var model
    let tab: HermesAppModel.ChatTab

    var body: some View {
        EffortMenu(
            effort: tab.draft.reasoning ?? "",
            choices: [""] + ReasoningEffort.levels,
            fast: tab.draft.fast == true,
            onEffort: { effort in model.setDraftReasoning(tab.id, effort: effort.isEmpty ? nil : effort) },
            onFast: { enabled in model.setDraftFast(tab.id, enabled: enabled) }
        )
    }
}

/// The effort pill and its menu: the levels, then fast mode. `""` stands for the gateway's
/// default where `choices` offers it.
private struct EffortMenu: View {
    let effort: String
    let choices: [String]
    let fast: Bool
    let onEffort: (String) -> Void
    let onFast: (Bool) -> Void

    /// A level as people read it (Android's `effortLabel`).
    static func label(_ level: String) -> String {
        switch level {
        case "": "Default"
        case "xhigh": "Extra high"
        default: level.capitalized
        }
    }

    var body: some View {
        let text = effort.isEmpty ? "Effort" : Self.label(effort)
        Menu {
            Picker("Reasoning", selection: Binding(get: { effort }, set: { if $0 != effort { onEffort($0) } })) {
                ForEach(choices, id: \.self) { Text(Self.label($0)).tag($0) }
            }
            .pickerStyle(.inline)
            Section(titled: "Fast mode asks for the provider's priority tier, where it has one.") {
                Toggle("Fast mode", systemImage: "bolt", isOn: Binding(get: { fast }, set: { if $0 != fast { onFast($0) } }))
            }
        } label: {
            Pill(text: text, systemImage: fast ? "bolt.fill" : "gauge.with.dots.needle.50percent")
        }
        .accessibilityLabel(fast ? "Reasoning effort: \(text), fast mode on" : "Reasoning effort: \(text)")
    }
}

// MARK: - Approval mode

/// When Hermes asks before running commands (`config.set approvals.mode`). Turning asking off
/// waits for a yes, as on Android.
private struct ApprovalModePill: View {
    @Environment(HermesAppModel.self) private var model
    let ref: SessionRef
    let tabId: HermesAppModel.ChatTab.ID
    @State private var confirmingOff = false

    struct Mode: Hashable {
        let value: String
        let label: String
    }

    /// The owner's `approvals.mode` values (`gateway/session_tui_config.py`).
    static let modes = [Mode(value: "manual", label: "Ask every time"), Mode(value: "smart", label: "Smart"),
                        Mode(value: "off", label: "Never ask")]

    var body: some View {
        let current = current
        Menu {
            ForEach(Self.modes, id: \.self) { mode in
                Button {
                    if mode.value == "off" {
                        confirmingOff = true
                    } else {
                        Task { await model.pickApprovalMode(mode.value, in: tabId) }
                    }
                } label: {
                    if current == mode.value {
                        Label(mode.label, systemImage: "checkmark")
                    } else {
                        Text(mode.label)
                    }
                }
            }
        } label: {
            Pill(text: Self.modes.first { $0.value == current }?.label ?? "Approvals", systemImage: "hand.raised",
                 tint: current == "off" ? AppTheme.warning : AppTheme.muted)
        }
        .accessibilityLabel("Approvals: \(Self.modes.first { $0.value == current }?.label ?? current)")
        .alert("Never Ask Before Commands?", isPresented: $confirmingOff) {
            Button("Never Ask", role: .destructive) { Task { await model.pickApprovalMode("off", in: tabId) } }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Hermes will run commands in this chat without asking you first.")
        }
    }

    private var current: String {
        let info = model.shownInfo(ref, in: tabId)
        return info.approvalMode ?? (info.yolo == true ? "off" : "manual")
    }
}

// MARK: - Context

/// `12.3k / 200k`, or just "Context" until the session reports its tokens. Opens what fills it.
private struct ContextPill: View {
    @Environment(HermesAppModel.self) private var model
    let ref: SessionRef
    let scope: ProfileScope
    @State private var isPresented = false

    var body: some View {
        let session = model.sessionBox(for: ref)
        let used = session?.usage?.contextTokens
        let total = session?.usage?.contextLength ?? session?.info.contextLength
        Button {
            isPresented = true
        } label: {
            if let used {
                let full = total.map { $0 > 0 && Double(used) / Double($0) > 0.85 } ?? false
                Pill(text: total.map { "\(Self.short(used)) / \(Self.short($0))" } ?? "\(Self.short(used)) tokens",
                     systemImage: "chart.bar.doc.horizontal", tint: full ? AppTheme.warning : AppTheme.muted, menu: false)
            } else {
                Pill(text: "Context", systemImage: "chart.bar.doc.horizontal", menu: false)
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel(used.map { used in total.map { "Context: \(Self.short(used)) of \(Self.short($0)) tokens" } ?? "Context: \(Self.short(used)) tokens" } ?? "Context")
        .sheet(isPresented: $isPresented) {
            ContextBreakdownView(ref: ref, scope: scope)
        }
    }

    static func short(_ n: UInt64) -> String {
        n >= 1000 ? String(format: "%.1fk", Double(n) / 1000) : "\(n)"
    }
}

/// What fills the session's context window (`session.context_breakdown`), and the profile's plan
/// usage (`usage.bars`) when it has one. Ported from the Mac's popover.
private struct ContextBreakdownView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let ref: SessionRef
    let scope: ProfileScope

    var body: some View {
        NavigationStack {
            List {
                Section(titled: "Context window") {
                    switch model.contextBreakdowns[ref] {
                    case .none, .loading:
                        ProgressView("Reading the context…")
                    case .failed(let message):
                        retry(message) { await model.loadContextBreakdown(ref) }
                    case .loaded(let breakdown):
                        breakdownRows(breakdown)
                    }
                }
                Section(titled: "Plan") {
                    usageRows
                }
            }
            .navigationTitle("Context")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
        .presentationDetents([.medium, .large])
        .task {
            await model.loadContextBreakdown(ref)
            await model.loadUsage(scope)
        }
    }

    @ViewBuilder
    private func breakdownRows(_ b: ContextBreakdown) -> some View {
        if b.categories.isEmpty {
            Text("Nothing counted yet: the agent builds its context with the first turn.")
                .foregroundStyle(AppTheme.muted)
        } else {
            let total = max(b.contextMax, b.categories.reduce(0) { $0 + $1.tokens }, 1)
            GeometryReader { geo in
                HStack(spacing: 1) {
                    ForEach(b.categories, id: \.id) { category in
                        Rectangle()
                            .fill(Color(hexString: category.color) ?? AppTheme.accent)
                            .frame(width: geo.size.width * CGFloat(category.tokens) / CGFloat(total))
                    }
                    Spacer(minLength: 0)
                }
            }
            .frame(height: 8)
            .background(AppTheme.surfaceAlt, in: Capsule())
            .clipShape(Capsule())
            .accessibilityElement()
            .accessibilityLabel("\(b.contextPercent) percent of the context window in use")
            ForEach(b.categories, id: \.id) { category in
                HStack(spacing: 8) {
                    Circle().fill(Color(hexString: category.color) ?? AppTheme.accent).frame(width: 8, height: 8).accessibilityHidden(true)
                    Text(category.label)
                    Spacer()
                    Text(ContextPill.short(category.tokens)).monospacedDigit().foregroundStyle(AppTheme.muted)
                }
            }
        }
        HStack {
            // A chat with no agent running on the gateway gives only the estimate, with no window size.
            if b.contextMax > 0 {
                Text("\(ContextPill.short(b.contextUsed)) of \(ContextPill.short(b.contextMax)) (\(b.contextPercent)%)").monospacedDigit()
            } else {
                Text("\(ContextPill.short(max(b.contextUsed, b.estimatedTotal))) tokens").monospacedDigit()
            }
            Spacer()
            if b.contextEstimated { Text("estimated").foregroundStyle(AppTheme.muted) }
        }
        .font(AppFont.callout)
        ForEach(b.files, id: \.path) { file in
            HStack {
                Image(systemName: file.loaded ? "doc.text" : "doc.text.magnifyingglass").foregroundStyle(AppTheme.muted).accessibilityHidden(true)
                Text(file.label).lineLimit(1)
                Spacer()
                Text(file.loaded ? ContextPill.short(file.estTokens) : file.status).foregroundStyle(AppTheme.muted)
            }
            .font(AppFont.callout)
        }
    }

    @ViewBuilder
    private var usageRows: some View {
        switch model.usage[scope] {
        case .none, .loading:
            ProgressView()
        case .failed(let message):
            retry(message) { await model.loadUsage(scope) }
        case .loaded(let usage):
            if usage.available, usage.planBar != nil || usage.topupBar != nil {
                if let name = usage.planName {
                    LabeledContent("Plan", value: name)
                }
                ForEach([usage.planBar, usage.topupBar].compactMap { $0 }, id: \.kind) { bar in
                    VStack(alignment: .leading, spacing: 4) {
                        ProgressView(value: bar.fillFraction)
                        HStack {
                            Text(bar.kind == "plan" ? "Plan" : "Top-up")
                            Spacer()
                            Text("\(bar.remainingDisplay) left of \(bar.totalDisplay)").monospacedDigit()
                        }
                        .font(AppFont.caption)
                        .foregroundStyle(AppTheme.muted)
                    }
                    .accessibilityElement(children: .combine)
                }
                if let renews = usage.renewsDisplay {
                    Text("Renews \(renews)").font(AppFont.caption).foregroundStyle(AppTheme.muted)
                }
            } else {
                Text("No plan usage for this profile.").foregroundStyle(AppTheme.muted)
            }
        }
    }

    private func retry(_ message: String, _ action: @escaping () async -> Void) -> some View {
        HStack {
            Text(message).foregroundStyle(.red)
            Spacer()
            Button("Retry") { Task { await action() } }
        }
    }
}

extension Color {
    /// `#rrggbb` or `rrggbb`, as the gateway names its chart colours.
    init?(hexString: String) {
        let hex = hexString.hasPrefix("#") ? String(hexString.dropFirst()) : hexString
        guard hex.count == 6, let value = UInt32(hex, radix: 16) else { return nil }
        self.init(red: Double((value >> 16) & 0xFF) / 255, green: Double((value >> 8) & 0xFF) / 255, blue: Double(value & 0xFF) / 255)
    }
}
