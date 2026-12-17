import HermesCore
import SwiftUI

/// Settings ▸ Profiles (`app/profiles`): the gateway's agent profiles. A profile's screen edits
/// its description (or has Hermes write one), its default model and its `SOUL.md`, renames it,
/// exports it, shows the command that sets it up on a computer, and deletes it (after asking).
/// New Profile and Import sit in the "+" menu. Archives are written and read on the gateway's
/// host.
struct AdminProfilesView: View {
    @Environment(HermesAppModel.self) private var model
    @State private var showsDetail = false
    @State private var creating = false
    @State private var importing = false
    /// Another profile the user picked, held until they confirm dropping the selected one's edits.
    @State private var pendingProfile: PendingProfileSelection?

    /// A profile row tapped while the selected profile has unsaved edits (`review P2`).
    private struct PendingProfileSelection: Equatable {
        let name: String
        let currentName: String
        let losses: [String]
    }

    /// Open another profile, asking first when the selected one has unsaved edits.
    private func requestSelectProfile(_ name: String) {
        let losses = model.profileUnsavedEditLabels()
        if name != model.settings.profiles.selectedProfile?.name, !losses.isEmpty {
            pendingProfile = PendingProfileSelection(
                name: name,
                currentName: model.settings.profiles.selectedProfile?.name ?? "",
                losses: losses
            )
        } else {
            showsDetail = true
            Task { await model.selectSettingsProfile(name) }
        }
    }

    var body: some View {
        AdminListDetail(showsDetail: $showsDetail) {
            list
        } detail: {
            AdminProfileDetailView()
                .id(model.settings.profiles.selectedName)
        }
        .navigationTitle(SettingsPageId.profiles.title)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Menu {
                    Button("New Profile…", systemImage: "plus") { creating = true }
                    Button("Import Archive…", systemImage: "square.and.arrow.down") { importing = true }
                } label: {
                    Label("Add Profile", systemImage: "plus")
                }
                .disabled(model.settings.profiles.saving)
            }
        }
        .adminPane(.profiles) { await model.loadSettingsProfiles() }
        .alert(
            "Discard unsaved edits to “\(pendingProfile?.currentName ?? "")”?",
            isPresented: Binding(get: { pendingProfile != nil }, set: { if !$0 { pendingProfile = nil } }),
            presenting: pendingProfile
        ) { pending in
            Button("Discard and Open", role: .destructive) {
                showsDetail = true
                Task { await model.selectSettingsProfile(pending.name) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { pending in
            Text("The unsaved \(pending.losses.joined(separator: ", ")) for “\(pending.currentName)” will be lost.")
        }
        .sheet(isPresented: $creating) {
            AdminProfileCreateSheet()
        }
        .sheet(isPresented: $importing) {
            AdminProfileImportSheet()
        }
    }

    private var list: some View {
        let profiles = model.settings.profiles
        return List {
            AdminGatewaySection()
            AdminBannerSection(error: profiles.error, notice: profiles.notice)
            Section {
                if profiles.list?.value != nil {
                    ForEach(profiles.filteredProfiles, id: \.name) { entry in
                        Button {
                            requestSelectProfile(entry.name)
                        } label: {
                            AdminProfileRow(entry: entry, selected: entry.name == profiles.selectedProfile?.name)
                        }
                        .tint(.primary)
                        .disabled(profiles.saving || profiles.soulSaving)
                    }
                    if profiles.filteredProfiles.isEmpty {
                        Text("No profiles match.").foregroundStyle(.secondary)
                    }
                } else {
                    AdminLoadRow(error: profiles.list?.error) {
                        Task { await model.loadSettingsProfiles(force: true) }
                    }
                }
            } footer: {
                Text("Each profile is an agent with its own settings, keys, memory and chats.")
                    .font(AppFont.footnote)
            }
        }
        .searchable(text: Binding(
            get: { model.settings.profiles.searchQuery },
            set: { model.settings.profiles.searchQuery = $0 }
        ), prompt: "Search profiles")
        .refreshable { await model.loadSettingsProfiles(force: true) }
    }
}

private struct AdminProfileRow: View {
    @Environment(\.horizontalSizeClass) private var sizeClass
    let entry: ProfileListEntry
    let selected: Bool

    var body: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                HStack {
                    Text(entry.displayName.isEmpty ? entry.name : entry.displayName)
                    if entry.isDefault {
                        Text("Default")
                            .font(AppFont.ui(.caption2, .semibold))
                            .foregroundStyle(.secondary)
                    }
                }
                if let detail {
                    Text(detail)
                        .font(AppFont.footnote)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
            }
            Spacer()
            // On a wide screen the profile shows beside the list; mark which.
            if sizeClass == .regular && selected {
                Image(systemName: "checkmark").foregroundStyle(AppTheme.accent)
            }
        }
        .contentShape(Rectangle())
    }

    private var detail: String? {
        if !entry.description.isEmpty { return entry.description }
        return entry.model
    }
}

/// The selected profile.
private struct AdminProfileDetailView: View {
    @Environment(HermesAppModel.self) private var model
    @State private var renaming = false
    @State private var newName = ""
    @State private var exportPath = ""
    @State private var exportAsked = false
    @State private var overwriteDescription = false

    var body: some View {
        @Bindable var model = model
        let profiles = model.settings.profiles
        Group {
            if let entry = profiles.selectedProfile {
                Form {
                    AdminBannerSection(error: profiles.error, notice: profiles.notice)
                    Section {
                        LabeledContent("Name") { AdminCodeText(text: entry.name) }
                        if !entry.displayName.isEmpty {
                            LabeledContent("Shown as", value: entry.displayName)
                        }
                        LabeledContent("Skills", value: "\(entry.skillCount)")
                        if entry.gatewayRunning {
                            Label("Runs a gateway of its own", systemImage: "bolt.horizontal.circle")
                        }
                        Text(verbatim: entry.path)
                            .font(AppFont.mono(.caption))
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                        Button(entry.isDefault ? "Change the Shown Name…" : "Rename…", systemImage: "pencil") {
                            newName = entry.isDefault ? entry.displayName : entry.name
                            renaming = true
                        }
                        .disabled(profiles.saving)
                    }

                    Section {
                        TextField("Description", text: $model.settings.profiles.descriptionDraft, prompt: Text("What this agent is for"), axis: .vertical)
                            .lineLimit(2...6)
                        if entry.descriptionAuto {
                            Text("Hermes wrote this from the profile's files.")
                                .font(AppFont.footnote)
                                .foregroundStyle(.secondary)
                        }
                        Button("Save Description", systemImage: "checkmark.circle") {
                            Task { await model.saveSettingsProfileDescription() }
                        }
                        .disabled(profiles.saving || profiles.descriptionDraft == entry.description)
                        Toggle("Replace the description", isOn: $overwriteDescription)
                        Button("Describe Automatically", systemImage: "sparkles") {
                            Task { await model.autoDescribeSettingsProfile(overwrite: overwriteDescription) }
                        }
                        .disabled(profiles.saving)
                    } header: {
                        Text("Description")
                            .font(AppFont.footnote)
                    } footer: {
                        Text("Hermes can write one from SOUL.md and the profile's other files; it keeps an existing one unless you replace it.")
                            .font(AppFont.footnote)
                    }

                    Section {
                        TextField("Provider", text: $model.settings.profiles.providerDraft, prompt: Text("Gateway default"))
                            .adminPlainEntry()
                        TextField("Model", text: $model.settings.profiles.modelDraft, prompt: Text("Gateway default"))
                            .adminPlainEntry()
                        Button("Save Model", systemImage: "checkmark.circle") {
                            Task { await model.saveSettingsProfileModel() }
                        }
                        .disabled(profiles.saving
                            || (profiles.providerDraft == (entry.provider ?? "") && profiles.modelDraft == (entry.model ?? "")))
                    } header: {
                        Text("Default Model")
                            .font(AppFont.footnote)
                    } footer: {
                        Text("Leave both empty to use the gateway's default.")
                            .font(AppFont.footnote)
                    }

                    Section {
                        if profiles.soulLoading {
                            HStack {
                                Spacer()
                                ProgressView()
                                Spacer()
                            }
                        } else {
                            TextEditor(text: $model.settings.profiles.soulDraft)
                                .font(AppFont.mono(.callout))
                                .frame(minHeight: 220)
                            if !profiles.soulExists {
                                Text("No SOUL.md yet; saving writes one.")
                                    .font(AppFont.footnote)
                                    .foregroundStyle(.secondary)
                            }
                            Button(profiles.soulSaving ? "Saving…" : "Save SOUL.md", systemImage: "checkmark.circle") {
                                Task { await model.saveSettingsProfileSoul() }
                            }
                            .disabled(!profiles.isSoulDirty || profiles.soulSaving)
                            if profiles.isSoulDirty {
                                Button("Revert", systemImage: "arrow.uturn.backward", role: .destructive) {
                                    model.settings.profiles.soulDraft = model.settings.profiles.soulOriginal
                                }
                            }
                        }
                    } header: {
                        Text("SOUL.md")
                            .font(AppFont.footnote)
                    } footer: {
                        Text("Who the agent is and how it works, in its own words.")
                            .font(AppFont.footnote)
                    }

                    if let command = profiles.setupCommand, !command.isEmpty {
                        Section {
                            AdminCodeText(text: command)
                            AdminCopyButton(title: "Copy Command", text: command)
                        } header: {
                            Text("Command Line")
                                .font(AppFont.footnote)
                        } footer: {
                            Text("Run it in a terminal on the gateway's host to use this profile there.")
                                .font(AppFont.footnote)
                        }
                    }

                    Section {
                        TextField("Archive path", text: $exportPath, prompt: Text("Default location"))
                            .adminPlainEntry()
                        Button("Export Archive…", systemImage: "archivebox") {
                            exportAsked = true
                        }
                        .disabled(profiles.saving)
                        if let archive = profiles.lastExportArchive {
                            AdminCodeText(text: archive)
                            AdminCopyButton(title: "Copy Path", text: archive)
                        }
                    } header: {
                        Text("Export")
                            .font(AppFont.footnote)
                    } footer: {
                        Text("The archive is written on the gateway's host, at the path given or in its default folder.")
                            .font(AppFont.footnote)
                    }

                    if !entry.isDefault {
                        Section {
                            Button("Delete Profile…", systemImage: "trash", role: .destructive) {
                                model.requestDeleteSettingsProfile(entry)
                            }
                            .disabled(profiles.saving)
                        }
                    }
                }
                .scrollDismissesKeyboard(.interactively)
                .navigationTitle(entry.displayName.isEmpty ? entry.name : entry.displayName)
                .alert(entry.isDefault ? "Shown Name" : "Rename Profile", isPresented: $renaming) {
                    TextField(entry.isDefault ? "Shown name" : "Name", text: $newName)
                        .adminPlainEntry()
                    Button("Save") {
                        let name = newName.trimmingCharacters(in: .whitespacesAndNewlines)
                        Task { await model.renameSettingsProfile(name: entry.name, newName: name) }
                    }
                    .disabled(!entry.isDefault && newName.trimmingCharacters(in: .whitespaces).isEmpty)
                    Button("Cancel", role: .cancel) {}
                } message: {
                    Text(entry.isDefault
                        ? "The default profile keeps its name; this is the name it shows. Leave it empty to clear it."
                        : "Its chats and its place in Bots follow the new name.")
                }
                .adminConfirm(
                    exportAsked ? entry : nil,
                    title: { "Export “\($0.name)”?" },
                    message: { _ in "This writes an archive of the profile on the gateway's host. Use a private location." },
                    confirm: "Export",
                    destructive: false,
                    dismiss: { exportAsked = false },
                    action: { entry in
                        let output = exportPath.trimmingCharacters(in: .whitespacesAndNewlines)
                        await model.exportSettingsProfile(name: entry.name, output: output.isEmpty ? nil : output)
                    }
                )
            } else if profiles.list?.value != nil {
                ContentUnavailableView("No Profile", systemImage: "person.2", description: Text("Choose a profile."))
            } else {
                ProgressView()
            }
        }
        .adminPane(.profiles, isDetail: true)
        .adminConfirm(
            profiles.pendingDelete,
            title: { "Delete “\($0.name)”?" },
            message: { _ in "Its settings, keys, memory and chats go from the gateway. This can't be undone." },
            confirm: "Delete Profile",
            dismiss: { model.settings.profiles.pendingDelete = nil },
            action: { entry in await model.confirmDeleteSettingsProfile(entry) }
        )
    }
}

/// New Profile (`create-profile-dialog.tsx`): a name, what to copy from, a default model and an
/// optional `SOUL.md`.
private struct AdminProfileCreateSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var draft = AdminProfileDraft()

    var body: some View {
        let profiles = model.settings.profiles
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $draft.name, prompt: Text("research"))
                        .adminPlainEntry()
                } footer: {
                    Group {
                        if !draft.trimmedName.isEmpty, let problem = draft.nameProblem {
                            Text(problem).foregroundStyle(.red)
                        } else {
                            Text("Lowercase letters, digits, “-” and “_”.")
                        }
                    }
                    .font(AppFont.footnote)
                }
                Section {
                    Picker("Copy from", selection: $draft.cloneFrom) {
                        Text("Gateway's choice").tag(String?.none)
                        ForEach(profiles.profiles, id: \.name) { entry in
                            Text(entry.name).tag(Optional(entry.name))
                        }
                    }
                    Toggle("Copy its configuration", isOn: $draft.cloneConfig)
                } footer: {
                    Text("The configuration holds the profile's settings; its keys stay with it.")
                        .font(AppFont.footnote)
                }
                Section(titled: "Default Model") {
                    TextField("Provider", text: $draft.provider, prompt: Text("Gateway default"))
                        .adminPlainEntry()
                    TextField("Model", text: $draft.model, prompt: Text("Gateway default"))
                        .adminPlainEntry()
                }
                Section(titled: "SOUL.md (Optional)") {
                    TextEditor(text: $draft.soul)
                        .font(AppFont.mono(.callout))
                        .frame(minHeight: 140)
                }
                Section {
                    Toggle("No command-line alias", isOn: $draft.noAlias)
                } footer: {
                    Text("Otherwise the gateway's host gets a shell command named after the profile.")
                        .font(AppFont.footnote)
                }
                if let error = profiles.error {
                    Section {
                        Text(error).foregroundStyle(.red)
                    }
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .navigationTitle("New Profile")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Create") {
                        let request = draft.request
                        Task {
                            if await model.createSettingsProfile(request) { dismiss() }
                        }
                    }
                    .disabled(draft.nameProblem != nil || profiles.saving)
                }
            }
        }
    }
}

/// Import a profile from an archive already on the gateway's host.
private struct AdminProfileImportSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var archive = ""
    @State private var name = ""
    @State private var importAsked = false

    var body: some View {
        let profiles = model.settings.profiles
        NavigationStack {
            Form {
                Section {
                    TextField("Archive", text: $archive, prompt: Text("/path/on/the/host/profile.tar.gz"))
                        .adminPlainEntry()
                    TextField("Name", text: $name, prompt: Text("Keep the archive's"))
                        .adminPlainEntry()
                } footer: {
                    Text("The archive must already be on the gateway's host. Over SSH or P2P the gateway may refuse an import.")
                        .font(AppFont.footnote)
                }
                if let error = profiles.error {
                    Section {
                        Text(error).foregroundStyle(.red)
                    }
                }
            }
            .navigationTitle("Import Profile")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Import…") { importAsked = true }
                    .disabled(archive.trimmingCharacters(in: .whitespaces).isEmpty || profiles.saving)
                }
            }
            .adminConfirm(
                importAsked ? archive.trimmingCharacters(in: .whitespacesAndNewlines) : nil,
                title: { _ in "Import Profile?" },
                message: { "The gateway will restore the profile from \($0). Use an archive you trust." },
                confirm: "Import",
                destructive: false,
                dismiss: { importAsked = false },
                action: { path in
                    let newName = name.trimmingCharacters(in: .whitespacesAndNewlines)
                    if await model.importSettingsProfile(archive: path, name: newName.isEmpty ? nil : newName) {
                        dismiss()
                    }
                }
            )
        }
    }
}
