import Foundation
import HermesCore
import Observation

/// Observable state for Settings -> Profiles admin panel (`apps/desktop/src/app/profiles/index.tsx`).
struct SettingsProfilesState {
    var list: LoadState<[ProfileListEntry]>?
    var searchQuery = ""
    var selectedName: String?
    var soulOriginal = ""
    var soulDraft = ""
    var soulExists = true
    var soulLoading = false
    var soulSaving = false
    var descriptionDraft = ""
    var modelDraft = ""
    var providerDraft = ""
    var setupCommand: String?
    var lastExportArchive: String?
    var pendingDelete: ProfileListEntry?
    var saving = false
    var error: String?
    var notice: String?

    var profiles: [ProfileListEntry] {
        list?.value ?? []
    }

    var filteredProfiles: [ProfileListEntry] {
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return profiles }
        return profiles.filter { entry in
            entry.name.lowercased().contains(q)
                || entry.displayName.lowercased().contains(q)
                || entry.description.lowercased().contains(q)
                || (entry.model ?? "").lowercased().contains(q)
        }
    }

    var selectedProfile: ProfileListEntry? {
        guard let selectedName else { return profiles.first(where: \.isDefault) ?? profiles.first }
        return profiles.first { $0.name == selectedName } ?? profiles.first
    }

    var isSoulDirty: Bool {
        soulDraft != soulOriginal
    }

    mutating func syncDrafts(from entry: ProfileListEntry?) {
        descriptionDraft = entry?.description ?? ""
        modelDraft = entry?.model ?? ""
        providerDraft = entry?.provider ?? ""
    }

    /// A reload of the same profile: take the gateway's values only into fields the user hasn't edited.
    mutating func refreshDrafts(was previous: ProfileListEntry?, now next: ProfileListEntry?) {
        if descriptionDraft == (previous?.description ?? "") { descriptionDraft = next?.description ?? "" }
        if modelDraft == (previous?.model ?? "") { modelDraft = next?.model ?? "" }
        if providerDraft == (previous?.provider ?? "") { providerDraft = next?.provider ?? "" }
    }

    mutating func clearForGatewaySwitch() {
        list = nil
        selectedName = nil
        soulOriginal = ""
        soulDraft = ""
        soulExists = true
        soulLoading = false
        soulSaving = false
        descriptionDraft = ""
        modelDraft = ""
        providerDraft = ""
        setupCommand = nil
        lastExportArchive = nil
        pendingDelete = nil
        saving = false
        error = nil
        notice = nil
    }
}

extension HermesAppModel {
    private func activeProfilesGatewayId() -> String? {
        _ = ensureSettingsScope()
        guard let gatewayId = settings.scope?.gatewayId, isConnected(gatewayId) else { return nil }
        return gatewayId
    }

    /// The gateway a profile write goes to: the Settings scope's, only while it is still connected.
    private func profilesWriteGatewayId() -> String? {
        guard let gatewayId = settings.scope?.gatewayId, isConnected(gatewayId) else {
            settings.profiles.error = "This gateway is no longer connected."
            return nil
        }
        return gatewayId
    }

    private func stillProfilesGateway(_ gatewayId: String, _ generation: Int) -> Bool {
        let current = settings.scope?.gatewayId ?? activeGateway?.id
        return settingsTasks.generation == generation && current == gatewayId
    }

    /// Load profiles for the active Settings gateway and load `SOUL.md` for the selected profile.
    func loadSettingsProfiles(force: Bool = false) async {
        guard let gatewayId = activeProfilesGatewayId() else { return }
        let generation = settingsTasks.generation
        if !force, settings.profiles.list?.value != nil { return }

        if settings.profiles.list?.value == nil {
            settings.profiles.list = .loading
        }
        settings.profiles.error = nil

        do {
            let loaded = try await client.profilesListRest(gatewayId: gatewayId)
            guard stillProfilesGateway(gatewayId, generation) else { return }
            let previousName = settings.profiles.selectedName
            let previous = settings.profiles.profiles.first { $0.name == previousName }
            settings.profiles.list = .loaded(loaded)
            let chosen: ProfileListEntry? = {
                if let current = settings.profiles.selectedName,
                   let match = loaded.first(where: { $0.name == current }) {
                    return match
                }
                return loaded.first(where: \.isDefault) ?? loaded.first
            }()
            settings.profiles.selectedName = chosen?.name
            // Another save or a refresh keeps what the user is still editing on the same profile.
            let sameProfile = previous != nil && chosen?.name == previous?.name
            if sameProfile {
                settings.profiles.refreshDrafts(was: previous, now: chosen)
            } else {
                settings.profiles.syncDrafts(from: chosen)
            }
            if let chosen, !(sameProfile && settings.profiles.isSoulDirty) {
                await loadSelectedProfileSoulAndCommand(
                    gatewayId: gatewayId,
                    name: chosen.name,
                    generation: generation
                )
            }
        } catch is CancellationError {
            return
        } catch {
            guard stillProfilesGateway(gatewayId, generation) else { return }
            let msg = error.hermesMessage
            settings.profiles.error = msg
            if settings.profiles.list?.value == nil {
                settings.profiles.list = .failed(msg)
            }
        }
    }

    /// Select a profile row and fetch its `SOUL.md` and setup CLI command.
    func selectSettingsProfile(_ name: String) async {
        guard let gatewayId = activeProfilesGatewayId() else { return }
        let generation = settingsTasks.generation
        settings.profiles.selectedName = name
        settings.profiles.lastExportArchive = nil
        settings.profiles.error = nil
        settings.profiles.notice = nil
        let entry = settings.profiles.profiles.first { $0.name == name }
        settings.profiles.syncDrafts(from: entry)
        await loadSelectedProfileSoulAndCommand(gatewayId: gatewayId, name: name, generation: generation)
    }

    private func loadSelectedProfileSoulAndCommand(
        gatewayId: String,
        name: String,
        generation: Int
    ) async {
        settings.profiles.soulLoading = true
        settings.profiles.soulOriginal = ""
        settings.profiles.soulDraft = ""
        settings.profiles.setupCommand = nil

        do {
            async let soulReq = client.profileSoulGet(gatewayId: gatewayId, name: name)
            async let cmdReq = client.profileSetupCommand(gatewayId: gatewayId, name: name)
            let (soul, cmd) = try await (soulReq, cmdReq)
            guard stillProfilesGateway(gatewayId, generation),
                  settings.profiles.selectedName == name
            else { return }
            settings.profiles.soulOriginal = soul.content
            settings.profiles.soulDraft = soul.content
            settings.profiles.soulExists = soul.exists
            settings.profiles.setupCommand = cmd
        } catch is CancellationError {
            return
        } catch {
            guard stillProfilesGateway(gatewayId, generation),
                  settings.profiles.selectedName == name
            else { return }
            settings.profiles.error = error.hermesMessage
        }
        if stillProfilesGateway(gatewayId, generation),
           settings.profiles.selectedName == name {
            settings.profiles.soulLoading = false
        }
    }

    /// Create a profile (`POST /api/profiles` + automatic `PUT /soul` fallback in Rust core).
    @discardableResult
    func createSettingsProfile(_ req: ProfileRestCreateRequest) async -> Bool {
        guard let gatewayId = profilesWriteGatewayId() else { return false }
        let generation = settingsTasks.generation
        settings.profiles.saving = true
        settings.profiles.error = nil
        settings.profiles.notice = nil
        defer {
            if stillProfilesGateway(gatewayId, generation) { settings.profiles.saving = false }
        }

        do {
            let outcome = try await client.profileCreateRest(gatewayId: gatewayId, req: req)
            guard stillProfilesGateway(gatewayId, generation) else { return false }
            settings.profiles.selectedName = outcome.name
            settings.profiles.notice = outcome.warning ?? "Created profile “\(outcome.name)”."
            await loadSettingsProfiles(force: true)
            return true
        } catch is CancellationError {
            return false
        } catch {
            guard stillProfilesGateway(gatewayId, generation) else { return false }
            settings.profiles.error = error.hermesMessage
            return false
        }
    }

    /// Rename a custom slug or set presentation `display_name` on `default`.
    @discardableResult
    func renameSettingsProfile(name: String, newName: String) async -> Bool {
        guard let gatewayId = profilesWriteGatewayId() else { return false }
        let generation = settingsTasks.generation
        settings.profiles.saving = true
        settings.profiles.error = nil
        settings.profiles.notice = nil
        defer {
            if stillProfilesGateway(gatewayId, generation) { settings.profiles.saving = false }
        }

        do {
            let outcome = try await client.profileRename(gatewayId: gatewayId, name: name, newName: newName)
            guard stillProfilesGateway(gatewayId, generation) else {
                if name != "default" {
                    await followRenamedProfile(gatewayId: gatewayId, from: outcome.oldName, to: outcome.newName)
                }
                return false
            }
            settings.profiles.selectedName = outcome.newName
            if name == "default" {
                settings.profiles.notice = outcome.displayName.isEmpty
                    ? "Cleared default profile display name."
                    : "Updated default display name to “\(outcome.displayName)”."
            } else {
                settings.profiles.notice = "Renamed “\(outcome.oldName)” to “\(outcome.newName)”."
            }
            await loadSettingsProfiles(force: true)
            if name != "default" {
                await followRenamedProfile(gatewayId: gatewayId, from: outcome.oldName, to: outcome.newName)
            }
            return true
        } catch is CancellationError {
            return false
        } catch {
            guard stillProfilesGateway(gatewayId, generation) else { return false }
            settings.profiles.error = error.hermesMessage
            return false
        }
    }

    /// Save `SOUL.md` for the currently selected profile.
    func saveSettingsProfileSoul() async {
        guard let gatewayId = profilesWriteGatewayId(),
              let name = settings.profiles.selectedProfile?.name
        else { return }
        let draft = settings.profiles.soulDraft
        let generation = settingsTasks.generation
        settings.profiles.soulSaving = true
        settings.profiles.error = nil
        settings.profiles.notice = nil
        defer {
            if stillProfilesGateway(gatewayId, generation) { settings.profiles.soulSaving = false }
        }

        do {
            try await client.profileSoulSet(gatewayId: gatewayId, name: name, content: draft)
            guard stillProfilesGateway(gatewayId, generation) else { return }
            guard settings.profiles.selectedName == name else { return }
            settings.profiles.soulOriginal = draft
            settings.profiles.soulExists = true
            settings.profiles.notice = "Saved SOUL.md for “\(name)”."
        } catch is CancellationError {
            return
        } catch {
            guard stillProfilesGateway(gatewayId, generation) else { return }
            settings.profiles.error = error.hermesMessage
        }
    }

    /// Update the selected profile's manual description.
    func saveSettingsProfileDescription() async {
        guard let gatewayId = profilesWriteGatewayId(),
              let name = settings.profiles.selectedProfile?.name
        else { return }
        let draft = settings.profiles.descriptionDraft
        let generation = settingsTasks.generation
        settings.profiles.saving = true
        settings.profiles.error = nil
        settings.profiles.notice = nil
        defer {
            if stillProfilesGateway(gatewayId, generation) { settings.profiles.saving = false }
        }

        do {
            try await client.profileDescriptionSet(gatewayId: gatewayId, name: name, description: draft)
            guard stillProfilesGateway(gatewayId, generation) else { return }
            settings.profiles.notice = "Updated description for “\(name)”."
            await loadSettingsProfiles(force: true)
        } catch is CancellationError {
            return
        } catch {
            guard stillProfilesGateway(gatewayId, generation) else { return }
            settings.profiles.error = error.hermesMessage
        }
    }

    /// Ask the gateway to auto-generate a description from the profile's identity files.
    func autoDescribeSettingsProfile(overwrite: Bool) async {
        guard let gatewayId = profilesWriteGatewayId(),
              let name = settings.profiles.selectedProfile?.name
        else { return }
        let generation = settingsTasks.generation
        settings.profiles.saving = true
        settings.profiles.error = nil
        settings.profiles.notice = nil
        defer {
            if stillProfilesGateway(gatewayId, generation) { settings.profiles.saving = false }
        }

        do {
            let out = try await client.profileDescribeAuto(gatewayId: gatewayId, name: name, overwrite: overwrite)
            guard stillProfilesGateway(gatewayId, generation) else { return }
            if out.ok {
                if settings.profiles.selectedName == name { settings.profiles.descriptionDraft = out.description }
                settings.profiles.notice = "Generated description for “\(name)”."
                await loadSettingsProfiles(force: true)
            } else {
                settings.profiles.error = switch out.reason {
                case "already_has_description": "Profile already has a description; enable overwrite to replace it."
                case "no_identity_files": "Profile has no SOUL.md or identity files to summarize yet."
                default: out.reason ?? "Could not auto-describe profile."
                }
            }
        } catch is CancellationError {
            return
        } catch {
            guard stillProfilesGateway(gatewayId, generation) else { return }
            settings.profiles.error = error.hermesMessage
        }
    }

    /// Save the selected profile's default provider/model override.
    func saveSettingsProfileModel() async {
        guard let gatewayId = profilesWriteGatewayId(),
              let name = settings.profiles.selectedProfile?.name
        else { return }
        let provider = settings.profiles.providerDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        let model = settings.profiles.modelDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        let generation = settingsTasks.generation
        settings.profiles.saving = true
        settings.profiles.error = nil
        settings.profiles.notice = nil
        defer {
            if stillProfilesGateway(gatewayId, generation) { settings.profiles.saving = false }
        }

        do {
            try await client.profileModelSet(
                gatewayId: gatewayId,
                name: name,
                provider: provider.isEmpty ? nil : provider,
                model: model.isEmpty ? nil : model
            )
            guard stillProfilesGateway(gatewayId, generation) else { return }
            settings.profiles.notice = "Updated model assignment for “\(name)”."
            await loadSettingsProfiles(force: true)
        } catch is CancellationError {
            return
        } catch {
            guard stillProfilesGateway(gatewayId, generation) else { return }
            settings.profiles.error = error.hermesMessage
        }
    }

    /// Export a profile archive on the gateway host. `extraFiles` adds root-level files, name to text.
    @discardableResult
    func exportSettingsProfile(name: String, output: String?, extraFiles: [String: String] = [:]) async -> ProfileExportOutcome? {
        guard let gatewayId = profilesWriteGatewayId() else { return nil }
        let generation = settingsTasks.generation
        settings.profiles.saving = true
        settings.profiles.error = nil
        settings.profiles.notice = nil
        defer {
            if stillProfilesGateway(gatewayId, generation) { settings.profiles.saving = false }
        }

        do {
            let outcome = try await client.profileExport(
                gatewayId: gatewayId,
                name: name,
                output: output,
                extraFiles: extraFiles
            )
            guard stillProfilesGateway(gatewayId, generation) else { return nil }
            settings.profiles.lastExportArchive = outcome.archive
            settings.profiles.notice = "Exported “\(name)” to \(outcome.archive)."
            return outcome
        } catch is CancellationError {
            return nil
        } catch {
            guard stillProfilesGateway(gatewayId, generation) else { return nil }
            settings.profiles.error = error.hermesMessage
            return nil
        }
    }

    /// Import a profile archive on the gateway host.
    @discardableResult
    func importSettingsProfile(archive: String, name: String?) async -> Bool {
        guard let gatewayId = profilesWriteGatewayId() else { return false }
        let generation = settingsTasks.generation
        settings.profiles.saving = true
        settings.profiles.error = nil
        settings.profiles.notice = nil
        defer {
            if stillProfilesGateway(gatewayId, generation) { settings.profiles.saving = false }
        }

        do {
            let outcome = try await client.profileImport(gatewayId: gatewayId, archive: archive, name: name)
            guard stillProfilesGateway(gatewayId, generation) else { return false }
            settings.profiles.selectedName = outcome.name
            settings.profiles.notice = "Imported profile “\(outcome.name)”."
            await loadSettingsProfiles(force: true)
            return true
        } catch is CancellationError {
            return false
        } catch {
            guard stillProfilesGateway(gatewayId, generation) else { return false }
            settings.profiles.error = error.hermesMessage
            return false
        }
    }

    /// Stage destructive confirmation before deleting a non-default profile (Owner Decision 2).
    func requestDeleteSettingsProfile(_ entry: ProfileListEntry) {
        if entry.isDefault {
            settings.profiles.error = "Cannot delete the default profile."
            return
        }
        settings.profiles.error = nil
        settings.profiles.pendingDelete = entry
    }

    /// Execute confirmed profile deletion via `HermesClient.deleteProfile`. The dialog passes the
    /// entry it showed: its binding clears `pendingDelete` before the button's Task runs.
    func confirmDeleteSettingsProfile(_ confirmed: ProfileListEntry? = nil) async {
        guard let entry = confirmed ?? settings.profiles.pendingDelete else { return }
        settings.profiles.pendingDelete = nil
        guard let gatewayId = profilesWriteGatewayId() else { return }
        if entry.isDefault {
            settings.profiles.error = "Cannot delete the default profile."
            return
        }

        let generation = settingsTasks.generation
        settings.profiles.saving = true
        settings.profiles.error = nil
        settings.profiles.notice = nil
        defer {
            if stillProfilesGateway(gatewayId, generation) { settings.profiles.saving = false }
        }

        do {
            let outcome = try await client.deleteProfile(gatewayId: gatewayId, name: entry.name)
            guard stillProfilesGateway(gatewayId, generation) else {
                await forgetDeletedProfile(gatewayId: gatewayId, name: entry.name)
                return
            }
            if settings.profiles.selectedName == entry.name {
                settings.profiles.selectedName = nil
            }
            if outcome.settlementPending {
                settings.profiles.notice = "Deleted “\(entry.name)” (identity settlement pending)."
            } else {
                settings.profiles.notice = "Deleted profile “\(entry.name)”."
            }
            await loadSettingsProfiles(force: true)
            await forgetDeletedProfile(gatewayId: gatewayId, name: entry.name)
        } catch is CancellationError {
            return
        } catch {
            guard stillProfilesGateway(gatewayId, generation) else { return }
            settings.profiles.error = error.hermesMessage
        }
    }

    // MARK: - The rest of the app follows a renamed or deleted profile

    /// A deleted profile leaves the workspace as a deleted bot does (`deleteBot`): its tabs close,
    /// a selection of it moves to the gateway's default, and the sidebar and roster are read again.
    private func forgetDeletedProfile(gatewayId: String, name: String) async {
        for tab in tabs where tab.gatewayId == gatewayId && tab.profile == name { closeTab(tab.id) }
        if selectedProfiles[gatewayId] == name { selectProfile(Self.defaultProfile, gatewayId: gatewayId) }
        bots.chats = bots.chats.filter { $0.value != "\(gatewayId)::\(name)" }
        if preferences.selectedBot == "\(gatewayId)::\(name)" {
            updatePreferences { $0.selectedBot = "\(gatewayId)::\(Self.defaultProfile)" }
        }
        await refreshBotRoster(gatewayId: gatewayId)
        await refreshSidebar(gatewayId: gatewayId, userInitiated: true)
        if settings.scope == ProfileScope(gatewayId: gatewayId, profile: name) {
            selectSettingsScope(ProfileScope(gatewayId: gatewayId, profile: Self.defaultProfile))
        }
    }

    /// A renamed profile's sessions now live under its new name: its tabs, the selection, its Bot
    /// Chats and the Settings scope follow it.
    private func followRenamedProfile(gatewayId: String, from old: String, to new: String) async {
        renameTabsProfile(gatewayId: gatewayId, from: old, to: new)
        if selectedProfiles[gatewayId] == old { selectProfile(new, gatewayId: gatewayId) }
        let (oldBot, newBot) = ("\(gatewayId)::\(old)", "\(gatewayId)::\(new)")
        bots.chats = bots.chats.mapValues { $0 == oldBot ? newBot : $0 }
        if preferences.selectedBot == oldBot {
            updatePreferences { $0.selectedBot = newBot }
        }
        await refreshBotRoster(gatewayId: gatewayId)
        await refreshSidebar(gatewayId: gatewayId, userInitiated: true)
        if settings.scope == ProfileScope(gatewayId: gatewayId, profile: old) {
            selectSettingsScope(ProfileScope(gatewayId: gatewayId, profile: new))
        }
    }
}
