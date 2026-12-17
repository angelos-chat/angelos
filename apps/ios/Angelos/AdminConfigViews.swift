import HermesCore
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// Settings ▸ Configuration: the profile's agent settings in desktop's eight sections (the
/// schema-driven editor, `config-settings.tsx`), each on its own screen. Edits in every section
/// gather in one draft that Save sends as a sparse diff. The menu exports the profile's own
/// settings to Files, imports a file, or resets to Hermes' defaults; the last two ask first.
struct AdminConfigurationView: View {
    @Environment(HermesAppModel.self) private var model
    @State private var importing = false
    @State private var importTarget: AdminSettingsTarget?
    @State private var exportAsked = false

    var body: some View {
        let config = model.settings.config
        List {
            AdminScopeSection()
            AdminBannerSection(error: config.draftJson != nil ? config.error : nil, notice: config.notice)
            if config.hasUnsavedChanges {
                AdminConfigUnsavedSection()
            }
            Section {
                if config.draftJson != nil {
                    ForEach(SettingsPaneId.configPanes) { pane in
                        NavigationLink {
                            AdminConfigSectionView(pane: pane)
                        } label: {
                            Label(pane.label, systemImage: pane.systemImage)
                        }
                    }
                } else {
                    AdminLoadRow(error: config.error) {
                        Task { await model.loadSettingsConfig(force: true) }
                    }
                }
            } footer: {
                Text("Hermes reads these from the profile's config.yaml on the gateway.")
                    .font(AppFont.footnote)
            }
        }
        .navigationTitle(SettingsPageId.configuration.title)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Menu {
                    Button("Export…", systemImage: "square.and.arrow.up") { exportAsked = true }
                    Button("Import…", systemImage: "square.and.arrow.down") {
                        importTarget = model.adminSettingsTarget
                        importing = true
                    }
                    Divider()
                    Button("Reset to Defaults…", systemImage: "arrow.counterclockwise", role: .destructive) {
                        model.requestResetConfigToDefaults()
                    }
                } label: {
                    Label("Configuration Actions", systemImage: "ellipsis.circle")
                }
                .disabled(config.saving || config.draftJson == nil)
            }
        }
        .refreshable { await model.loadSettingsConfig(force: true) }
        .adminPane(.configModel) { await model.loadSettingsConfig() }
        // The wipe of every toolset is asked about on the section that changed them.
        .adminConfirm(
            Self.confirmation(config.confirmation, toolsetWipe: false),
            title: { $0.title },
            message: { $0.message },
            confirm: config.confirmation?.confirmLabel ?? "OK",
            dismiss: { model.settings.config.confirmation = nil },
            action: { pending in await model.confirmSettingsConfig(pending) }
        )
        .adminConfirm(
            exportAsked ? true : nil,
            title: { _ in "Export Configuration?" },
            message: { _ in "The file holds this profile's own settings as plain text. Keep it somewhere private." },
            confirm: "Export",
            destructive: false,
            dismiss: { exportAsked = false },
            action: { _ in await model.exportConfigFile() }
        )
        .fileImporter(isPresented: $importing, allowedContentTypes: [.json, .plainText]) { result in
            importFile(result)
        }
    }

    private func importFile(_ result: Result<URL, Error>) {
        guard model.isCurrentAdminTarget(importTarget) else { return }
        importTarget = nil
        switch result {
        case .success(let url):
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            model.importConfigFile(url)
        case .failure(let error):
            model.settings.config.error = "Could not import configuration: \(error.localizedDescription)"
        }
    }

    /// The pending question this screen asks: a section asks about a toolset wipe (its field
    /// changed them), this list about the rest (its menu).
    static func confirmation(_ pending: SettingsConfirmation?, toolsetWipe: Bool) -> SettingsConfirmation? {
        guard let pending else { return nil }
        var isWipe = false
        if case .wipeToolsets = pending { isWipe = true }
        return isWipe == toolsetWipe ? pending : nil
    }
}

/// Unsaved edits: Save sends them all, Discard drops them all.
private struct AdminConfigUnsavedSection: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let saving = model.settings.config.saving
        Section {
            Button(saving ? "Saving…" : "Save Changes", systemImage: "checkmark.circle") {
                Task { await model.saveConfigDraft() }
            }
            .disabled(saving)
            Button("Discard Changes", systemImage: "arrow.uturn.backward", role: .destructive) {
                model.discardConfigDraftChanges()
            }
            .disabled(saving)
        } header: {
            Text("Unsaved Changes")
                .font(AppFont.footnote)
        } footer: {
            Text("Changes in every section wait here until you save them.")
                .font(AppFont.footnote)
        }
    }
}

/// One section of the configuration: desktop's curated fields only (`visibleConfigFields`), with
/// a filter.
struct AdminConfigSectionView: View {
    @Environment(HermesAppModel.self) private var model
    let pane: SettingsPaneId

    var body: some View {
        @Bindable var model = model
        let config = model.settings.config
        let sectionId = pane.configSectionId ?? ""
        List {
            AdminBannerSection(error: config.draftJson != nil ? config.error : nil, notice: config.notice)
            if config.hasUnsavedChanges {
                AdminConfigUnsavedSection()
            }
            if let draft = config.draftJson {
                let fields = model.visibleConfigFields(for: sectionId)
                Section {
                    if fields.isEmpty {
                        Text(model.settings.searchQuery.isEmpty ? "This gateway has none of this section's settings." : "No settings in this section match.")
                            .foregroundStyle(.secondary)
                    }
                    ForEach(fields, id: \.key) { field in
                        AdminConfigFieldRow(field: field, draftJson: draft)
                            // Asking about a toolset wipe, then its answer, shows the stored value again.
                            .id("\(field.key)|\(config.confirmation == nil)")
                    }
                }
            } else {
                Section {
                    AdminLoadRow(error: config.error) {
                        Task { await model.loadSettingsConfig(force: true) }
                    }
                }
            }
        }
        .navigationTitle(pane.label)
        .searchable(text: $model.settings.searchQuery, prompt: "Filter settings")
        .onDisappear { model.settings.searchQuery = "" }
        .scrollDismissesKeyboard(.interactively)
        .toolbar {
            if config.hasUnsavedChanges {
                ToolbarItem(placement: .primaryAction) {
                    Button("Save") { Task { await model.saveConfigDraft() } }
                        .disabled(config.saving)
                }
            }
        }
        .adminPane(pane) { await model.loadSettingsConfig() }
        .adminConfirm(
            AdminConfigurationView.confirmation(config.confirmation, toolsetWipe: true),
            title: { $0.title },
            message: { $0.message },
            confirm: config.confirmation?.confirmLabel ?? "OK",
            dismiss: { model.settings.config.confirmation = nil },
            action: { pending in await model.confirmSettingsConfig(pending) }
        )
    }
}

/// One setting, with the control its type calls for (`config-field.tsx`) and its description.
private struct AdminConfigFieldRow: View {
    @Environment(HermesAppModel.self) private var model
    let field: ConfigFieldSchema
    let draftJson: String

    var body: some View {
        let label = DesktopConfigSections.displayLabel(for: field.key)
        let raw = configGetNestedJson(configJson: draftJson, dottedPath: field.key)
        let current = DesktopConfigSections.decodedString(raw)
        let options = DesktopConfigSections.enumOptions(for: field, currentValue: current, configJson: draftJson)
        VStack(alignment: .leading, spacing: 6) {
            control(label: label, raw: raw, current: current ?? "", options: options)
            if let description = field.description, !description.isEmpty {
                Text(description)
                    .font(AppFont.footnote)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(.vertical, 2)
    }

    @ViewBuilder
    private func control(label: String, raw: String?, current: String, options: [String]?) -> some View {
        if field.key == "fallback_providers" {
            AdminFallbackModelsEditor(valueJson: raw) { update($0) }
        } else if field.fieldType == "boolean" {
            Toggle(label, isOn: Binding(
                get: {
                    field.key == "display.show_reasoning"
                        ? configEffectiveShowReasoning(configJson: draftJson)
                        : AdminConfigValue.bool(raw)
                },
                set: { update(AdminConfigValue.json($0)) }
            ))
        } else if let options {
            if DesktopConfigSections.freeInputKeys.contains(field.key) || field.searchable {
                Text(label).font(AppFont.subheadline)
                HStack {
                    TextField(label, text: Binding(
                        get: { current },
                        set: { update(AdminConfigValue.json(string: $0)) }
                    ), prompt: Text("Not set"))
                    .adminPlainEntry()
                    if !options.isEmpty {
                        Menu {
                            ForEach(options, id: \.self) { option in
                                Button(AdminConfigValue.optionLabel(key: field.key, option: option)) {
                                    update(AdminConfigValue.json(string: option))
                                }
                            }
                        } label: {
                            Label("Choose", systemImage: "chevron.up.chevron.down")
                                .labelStyle(.iconOnly)
                        }
                    }
                }
            } else {
                Picker(label, selection: Binding(
                    get: { current },
                    set: { update(AdminConfigValue.json(string: $0)) }
                )) {
                    ForEach(options, id: \.self) { option in
                        Text(AdminConfigValue.optionLabel(key: field.key, option: option)).tag(option)
                    }
                }
            }
        } else if field.fieldType == "number" {
            Text(label).font(AppFont.subheadline)
            AdminCommitField(title: label, stored: AdminConfigValue.numberText(raw), keyboard: .numbersAndPunctuation) { text in
                guard let json = AdminConfigValue.json(number: text) else { return false }
                update(json)
                return true
            }
        } else if field.fieldType == "list" {
            Text(label).font(AppFont.subheadline)
            AdminCommitField(title: "Comma-separated", stored: AdminConfigValue.listText(raw),
                             commitOnSubmit: field.key == "toolsets") { text in
                update(AdminConfigValue.json(list: text))
                return true
            }
        } else {
            Text(label).font(AppFont.subheadline)
            TextField(label, text: Binding(
                get: { current },
                set: { update(AdminConfigValue.json(string: $0)) }
            ), prompt: Text("Not set"), axis: .vertical)
            .adminPlainEntry()
        }
    }

    private func update(_ valueJson: String) {
        model.updateConfigField(key: field.key, valueJson: valueJson)
    }
}

/// Valid edits reach the draft while typing so Save includes the focused field. Toolsets wait for
/// Apply or Return because an empty list opens a confirmation.
private struct AdminCommitField: View {
    let title: String
    let stored: String
    var keyboard: UIKeyboardType = .default
    var commitOnSubmit = false
    let commit: (String) -> Bool
    @State private var text = ""
    @FocusState private var focused: Bool

    var body: some View {
        HStack {
            TextField(title, text: Binding(get: { text }, set: updateText), prompt: Text("Not set"))
                .keyboardType(keyboard)
                .adminPlainEntry()
                .focused($focused)
                .submitLabel(.done)
                .onSubmit(apply)
            if commitOnSubmit {
                Button("Apply", action: apply)
                    .buttonStyle(.borderless)
                    .disabled(text == stored)
            }
        }
        .onChange(of: focused) { _, isFocused in
            if !isFocused && !commitOnSubmit { apply() }
        }
        .onAppear { text = stored }
        .onChange(of: stored) { _, value in
            if !focused { text = value }
        }
    }

    private func updateText(_ value: String) {
        text = value
        if !commitOnSubmit { _ = commit(value) }
    }

    private func apply() {
        guard text != stored else { return }
        if !commit(text) { text = stored }
    }
}

/// `fallback-models-field.tsx`: provider and model rows, tried in order when the main model fails.
/// Only complete rows are saved; a half-filled row waits here.
private struct AdminFallbackModelsEditor: View {
    let valueJson: String?
    let save: (String) -> Void
    @State private var rows: [FallbackModelRow] = []

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(DesktopConfigSections.displayLabel(for: "fallback_providers")).font(AppFont.subheadline)
            ForEach(rows.indices, id: \.self) { index in
                HStack {
                    TextField("Provider", text: binding(index, \.provider))
                        .adminPlainEntry()
                    TextField("Model", text: binding(index, \.model))
                        .adminPlainEntry()
                    Button("Remove", systemImage: "minus.circle.fill", role: .destructive) {
                        guard rows.indices.contains(index) else { return }
                        rows.remove(at: index)
                        changed()
                    }
                    .labelStyle(.iconOnly)
                    .buttonStyle(.borderless)
                }
                .textFieldStyle(.roundedBorder)
            }
            Button("Add Fallback Model", systemImage: "plus") {
                rows.append(FallbackModelRow())
            }
            .buttonStyle(.borderless)
        }
        .onAppear { rows = DesktopConfigSections.fallbackRows(valueJson) }
        .onChange(of: valueJson) { _, value in
            // Follow outside changes (Discard, a reload); this editor's own echo leaves
            // half-filled rows alone.
            let echoed = DesktopConfigSections.fallbackRows(value)
            if DesktopConfigSections.fallbackValueJson(echoed) != DesktopConfigSections.fallbackValueJson(rows) {
                rows = echoed
            }
        }
    }

    private func binding(_ index: Int, _ keyPath: WritableKeyPath<FallbackModelRow, String>) -> Binding<String> {
        Binding(
            get: { rows.indices.contains(index) ? rows[index][keyPath: keyPath] : "" },
            set: { value in
                guard rows.indices.contains(index) else { return }
                rows[index][keyPath: keyPath] = value
                changed()
            }
        )
    }

    private func changed() {
        if let json = DesktopConfigSections.fallbackValueJson(rows) { save(json) }
    }
}
