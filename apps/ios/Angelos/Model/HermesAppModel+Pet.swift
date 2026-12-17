import Foundation
import HermesCore
import Observation

// MARK: - Pet Companion (`agent/pet/{constants,state}.py`, `apps/desktop/src/store/pet*.ts`, `tui_gateway/methods_session.py:1491-1764`)

enum PetAnimationState: String, CaseIterable, Sendable {
    case idle
    case wave
    case run
    case failed
    case review
    case jump
    case waiting

    /// Priority order mirroring `agent/pet/state.py::derive_pet_state`.
    static func derive(
        busy: Bool = false,
        awaitingInput: Bool = false,
        error: Bool = false,
        celebrate: Bool = false,
        justCompleted: Bool = false,
        toolRunning: Bool = false,
        reasoning: Bool = false
    ) -> PetAnimationState {
        if error { return .failed }
        if celebrate { return .jump }
        if justCompleted { return .wave }
        if awaitingInput { return .waiting }
        if toolRunning { return .run }
        if reasoning { return .review }
        if busy { return .run }
        return .idle
    }

    var aliases: [String] {
        switch self {
        case .wave: ["wave", "waving"]
        case .jump: ["jump", "jumping"]
        case .run: ["run", "running", "running-right"]
        default: [rawValue]
        }
    }

    /// Resolve `(rowIndex, frameCount)` from `stateRows` + `framesByRow`/`framesByState` (`pet-sprite.tsx:56-91`).
    static func resolveRow(
        for state: PetAnimationState,
        stateRows: [String],
        framesPerState: Int,
        framesByState: [String: UInt32],
        framesByRow: [String: UInt32]
    ) -> (rowIndex: Int, frameCount: Int) {
        let rows = stateRows.isEmpty
            ? ["idle", "running-right", "running-left", "waving", "jumping", "failed", "waiting", "running", "review"]
            : stateRows
        for alias in state.aliases {
            if let idx = rows.firstIndex(of: alias) {
                let count = Int(framesByRow[alias] ?? framesByState[state.rawValue] ?? UInt32(max(1, framesPerState)))
                return (idx, max(1, count))
            }
        }
        return (0, max(1, framesPerState))
    }
}

enum PetHatchStage: Equatable, Sendable {
    case row(state: String, done: Int?, total: Int?)
    case compose
    case save

    var label: String {
        switch self {
        case .row(let state, let done, let total):
            if let done, let total, total > 0 {
                return "Drawing \(state) (\(done)/\(total))…"
            }
            return "Drawing \(state)…"
        case .compose: return "Composing spritesheet…"
        case .save: return "Saving pet…"
        }
    }
}

enum PetConfirmAction: Identifiable, Equatable, Sendable {
    case removePet(slug: String, displayName: String, generated: Bool)

    var id: String {
        if case .removePet(let slug, _, _) = self { return slug }
        return ""
    }

    var title: String {
        if case .removePet(_, let name, let generated) = self {
            return generated ? "Delete \"\(name)\"?" : "Uninstall \"\(name)\"?"
        }
        return ""
    }

    var message: String {
        if case .removePet(_, _, let generated) = self {
            return generated
                ? "Generated pets are deleted permanently from the gateway."
                : "Uninstalls the local spritesheet files; curated pets can be re-installed later."
        }
        return ""
    }

    var confirmLabel: String {
        if case .removePet(_, _, let generated) = self {
            return generated ? "Delete" : "Uninstall"
        }
        return "Remove"
    }
}

struct PetWorkspaceState {
    var scope: ProfileScope?
    var infoLoad: LoadState<PetInfoOutcome>?
    var galleryLoad: LoadState<PetGalleryOutcome>?
    var thumbnails: [String: String] = [:]
    var generateStatus: PetGenerateStatusOutcome?
    var genPrompt = ""
    var genStyle = "auto"
    var genProvider = ""
    var genToken: String?
    var genCancelToken: String?
    var genGenerating = false
    var genHatching = false
    var genHatchStage: PetHatchStage?
    var genDrafts: [PetDraftEntry] = []
    var genSelectedIndex: UInt32 = 0
    var genHatchName = ""
    var genHatchDescription = ""
    var genHatchedPreview: PetHatchOutcome?
    var scaleValue: Double = 0.33
    var overlayShown = true
    var transientBeat: PetAnimationState?
    var renameSlug: String?
    var renameDraft = ""
    var pendingRemove: PetConfirmAction?
    var busy = false
    var error: String?
    var notice: String?

    var activePetInfo: PetInfoOutcome? {
        guard case .loaded(let info) = infoLoad, info.enabled else { return nil }
        return info
    }
}

final class PetTasks {
    var generation = 0
    var generateRunId = 0
    var hatchRunId = 0
    var pollTask: Task<Void, Never>?
    var beatTask: Task<Void, Never>?
    var refreshTask: Task<Void, Never>?
    var inFlightRefresh: (token: UUID, scope: ProfileScope, generation: Int, task: Task<Void, Never>)?
    /// Set when another refresh (e.g. `pet.changed` or post-mutation `selectPet`/`disablePetDisplay`)
    /// is requested while a refresh is already in flight, so exactly one follow-up pass runs after
    /// the current pass finishes.
    var refreshDirty = false

    func cancelAll() {
        generation &+= 1
        generateRunId &+= 1
        hatchRunId &+= 1
        pollTask?.cancel()
        pollTask = nil
        beatTask?.cancel()
        beatTask = nil
        refreshTask?.cancel()
        refreshTask = nil
        inFlightRefresh?.task.cancel()
        inFlightRefresh = nil
        refreshDirty = false
    }
}

extension HermesAppModel {
    var petScopeOptions: [CapabilityScopeOption] {
        capabilityScopeOptions
    }

    /// Derive the pet's animation row from the currently focused session (`agent/pet/state.py`).
    var currentPetAnimationState: PetAnimationState {
        if let beat = pet.transientBeat {
            return beat
        }
        guard let tab = focusedTab, let ref = tab.ref, let box = sessionBox(for: ref) else {
            return .idle
        }
        let todosDone = !box.todos.isEmpty && box.todos.allSatisfy {
            $0.status == "completed" || $0.status == "cancelled"
        }
        let mark = sessionMarks[ref]
        let awaiting = (mark?.pendingRequests ?? 0) > 0 || !box.unansweredRequests.isEmpty || mark?.secureInput != nil
        let busy = busySessions.contains(ref)
        let toolRunning = box.hasRunningTools
        return PetAnimationState.derive(
            busy: busy,
            awaitingInput: awaiting,
            error: false,
            celebrate: todosDone && !busy,
            justCompleted: false,
            toolRunning: toolRunning,
            reasoning: false
        )
    }

    func triggerPetBeat(_ beat: PetAnimationState, durationSeconds: Double = 2.8) {
        petTasks.beatTask?.cancel()
        pet.transientBeat = beat
        petTasks.beatTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(durationSeconds))
            guard let self, !Task.isCancelled else { return }
            if self.pet.transientBeat == beat {
                self.pet.transientBeat = nil
            }
        }
    }

    @discardableResult
    func ensurePetScope(refreshOnChange: Bool = true) -> ProfileScope? {
        let options = petScopeOptions.map(\.scope)
        if let current = pet.scope, options.contains(current) {
            return current
        }
        let settingsMatch = settings.scope.flatMap { options.contains($0) ? $0 : nil }
        let focused = focusedTab.map { ProfileScope(gatewayId: $0.gatewayId, profile: $0.profile) }
        let next = settingsMatch ?? focused.flatMap { options.contains($0) ? $0 : nil } ?? options.first
        if next != pet.scope {
            selectPetScope(next, refresh: refreshOnChange)
        }
        return pet.scope
    }

    func petWriteScope() -> ProfileScope? {
        guard let scope = pet.scope,
              petScopeOptions.contains(where: { $0.scope == scope })
        else { return nil }
        return scope
    }

    func selectPetScope(_ scope: ProfileScope?, refresh: Bool = true) {
        guard pet.scope != scope else { return }
        petTasks.generation &+= 1
        petTasks.generateRunId &+= 1
        petTasks.hatchRunId &+= 1
        petTasks.refreshTask?.cancel()
        petTasks.refreshTask = nil
        petTasks.inFlightRefresh?.task.cancel()
        petTasks.inFlightRefresh = nil
        petTasks.refreshDirty = false
        pet.scope = scope
        pet.infoLoad = nil
        pet.galleryLoad = nil
        pet.thumbnails = [:]
        pet.generateStatus = nil
        pet.genGenerating = false
        pet.genHatching = false
        pet.genHatchStage = nil
        pet.genDrafts = []
        pet.genToken = nil
        pet.genCancelToken = nil
        pet.genHatchedPreview = nil
        pet.pendingRemove = nil
        pet.renameSlug = nil
        pet.error = nil
        pet.notice = nil
        if scope != nil, refresh, !isShutDown {
            let lifecycle = lifecycleGeneration
            petTasks.refreshTask = Task { @MainActor [weak self] in
                guard let self, !Task.isCancelled, self.isLifecycleActive(lifecycle) else { return }
                await self.refreshActivePet()
            }
        }
    }

    func refreshActivePet() async {
        guard !isShutDown, let scope = ensurePetScope(refreshOnChange: false), isConnected(scope.gatewayId) else { return }
        let gen = petTasks.generation
        if let existing = petTasks.inFlightRefresh, existing.scope == scope, existing.generation == gen {
            // Mark dirty so the in-flight driver runs exactly one follow-up refresh after the
            // current pass finishes instead of silently dropping `pet.changed` or post-mutation updates.
            petTasks.refreshDirty = true
            await existing.task.value
            return
        }
        let lifecycle = lifecycleGeneration
        let token = UUID()
        petTasks.refreshDirty = false
        let task = Task { @MainActor [weak self] in
            guard let self else { return }
            while !Task.isCancelled,
                  self.isLifecycleActive(lifecycle),
                  self.petTasks.generation == gen,
                  self.pet.scope == scope,
                  self.isConnected(scope.gatewayId) {
                self.petTasks.refreshDirty = false
                await self.performPetRefreshOnce(scope: scope, generation: gen, lifecycle: lifecycle)
                guard !Task.isCancelled,
                      self.isLifecycleActive(lifecycle),
                      self.petTasks.generation == gen,
                      self.pet.scope == scope,
                      self.petTasks.refreshDirty
                else { break }
            }
            if self.petTasks.inFlightRefresh?.token == token {
                self.petTasks.inFlightRefresh = nil
            }
        }
        petTasks.inFlightRefresh = (token: token, scope: scope, generation: gen, task: task)
        await task.value
    }

    private func performPetRefreshOnce(scope: ProfileScope, generation gen: Int, lifecycle: UInt64) async {
        guard !Task.isCancelled, isLifecycleActive(lifecycle), petTasks.generation == gen, pet.scope == scope else { return }
        let cachedInfo = pet.infoLoad?.value
        do {
            // Mirror `pet-gallery.test.ts`: ask `pet.info.meta` first when we already hold bytes;
            // fall back to full `pet.info` if revision changed or gateway predates `pet.info.meta`.
            var knownRev: String?
            if let cachedInfo, cachedInfo.spritesheetBase64 != nil, let rev = cachedInfo.spritesheetRevision {
                do {
                    let meta = try await client.petInfoMeta(gatewayId: scope.gatewayId, profile: scope.profile)
                    guard isLifecycleActive(lifecycle), petTasks.generation == gen, pet.scope == scope else { return }
                    if let scale = meta.scale { pet.scaleValue = scale }
                    if !meta.enabled {
                        pet.infoLoad = .loaded(PetInfoOutcome(
                            enabled: false,
                            slug: nil,
                            displayName: nil,
                            mime: nil,
                            spritesheetBase64: nil,
                            spritesheetRevision: nil,
                            spritesheetUnchanged: false,
                            frameW: nil,
                            frameH: nil,
                            framesPerState: nil,
                            framesByState: [:],
                            framesByRow: [:],
                            loopMs: nil,
                            scale: meta.scale,
                            stateRows: []
                        ))
                        return
                    }
                    if meta.spritesheetRevision == rev, meta.slug == cachedInfo.slug {
                        if meta.displayName != cachedInfo.displayName || meta.scale != cachedInfo.scale {
                            var updated = cachedInfo
                            updated.displayName = meta.displayName ?? cachedInfo.displayName
                            updated.scale = meta.scale ?? cachedInfo.scale
                            pet.infoLoad = .loaded(updated)
                        }
                        return
                    }
                    knownRev = rev
                } catch {
                    // Older gateway lacking `pet.info.meta`: fall back to `pet.info`.
                }
            }
            if pet.infoLoad == nil {
                pet.infoLoad = .loading
            }
            let info = try await client.petInfo(gatewayId: scope.gatewayId, profile: scope.profile, knownRevision: knownRev)
            guard isLifecycleActive(lifecycle), petTasks.generation == gen, pet.scope == scope else { return }
            if info.spritesheetUnchanged, let cachedInfo {
                var merged = info
                merged.spritesheetBase64 = cachedInfo.spritesheetBase64
                merged.mime = merged.mime ?? cachedInfo.mime
                merged.frameW = merged.frameW ?? cachedInfo.frameW
                merged.frameH = merged.frameH ?? cachedInfo.frameH
                merged.framesPerState = merged.framesPerState ?? cachedInfo.framesPerState
                if merged.stateRows.isEmpty { merged.stateRows = cachedInfo.stateRows }
                pet.infoLoad = .loaded(merged)
            } else {
                pet.infoLoad = .loaded(info)
            }
            if let scale = info.scale { pet.scaleValue = scale }
        } catch {
            guard isLifecycleActive(lifecycle), petTasks.generation == gen, pet.scope == scope else { return }
            pet.infoLoad = .failed(error.hermesMessage)
        }
    }

    func loadPetGallery(force: Bool = false) async {
        guard let scope = ensurePetScope(), isConnected(scope.gatewayId) else {
            pet.galleryLoad = .failed("Gateway is disconnected.")
            return
        }
        if !force, case .loaded = pet.galleryLoad { return }
        let gen = petTasks.generation
        if pet.galleryLoad == nil {
            pet.galleryLoad = .loading
            if let local = try? await client.petGallery(gatewayId: scope.gatewayId, profile: scope.profile, localOnly: true),
               petTasks.generation == gen, pet.scope == scope {
                pet.galleryLoad = .loaded(local)
            }
        }
        do {
            async let fullTask = client.petGallery(gatewayId: scope.gatewayId, profile: scope.profile, localOnly: false)
            async let genStatusTask = client.petGenerateStatus(gatewayId: scope.gatewayId, profile: scope.profile)
            let full = try await fullTask
            guard petTasks.generation == gen, pet.scope == scope else { return }
            pet.galleryLoad = .loaded(full)
            if let status = try? await genStatusTask, petTasks.generation == gen, pet.scope == scope {
                pet.generateStatus = status
                if pet.genProvider.isEmpty {
                    pet.genProvider = status.providers.first(where: \.isDefault)?.name ?? status.providers.first?.name ?? ""
                }
            }
            for row in full.pets where pet.thumbnails[row.slug] == nil {
                guard petTasks.generation == gen, pet.scope == scope else { return }
                let url = row.spritesheetUrl.isEmpty ? nil : row.spritesheetUrl
                if let thumb = try? await client.petThumb(gatewayId: scope.gatewayId, profile: scope.profile, slug: row.slug, url: url),
                   thumb.ok, let uri = thumb.dataUri, petTasks.generation == gen, pet.scope == scope {
                    pet.thumbnails[row.slug] = uri
                }
            }
        } catch {
            guard petTasks.generation == gen, pet.scope == scope else { return }
            pet.galleryLoad = .failed(error.hermesMessage)
        }
    }

    func selectPet(_ slug: String) async {
        guard let scope = petWriteScope() else {
            pet.error = "Gateway disconnected."
            return
        }
        pet.busy = true
        pet.error = nil
        pet.notice = nil
        defer { pet.busy = false }
        do {
            let outcome = try await client.petSelect(gatewayId: scope.gatewayId, profile: scope.profile, slug: slug)
            guard pet.scope == scope else { return }
            pet.notice = "Adopted \(outcome.displayName ?? outcome.slug)."
            await refreshActivePet()
            await loadPetGallery(force: true)
        } catch {
            guard pet.scope == scope else { return }
            pet.error = error.hermesMessage
        }
    }

    func disablePetDisplay() async {
        guard let scope = petWriteScope() else {
            pet.error = "Gateway disconnected."
            return
        }
        pet.busy = true
        pet.error = nil
        pet.notice = nil
        defer { pet.busy = false }
        do {
            _ = try await client.petDisable(gatewayId: scope.gatewayId, profile: scope.profile)
            guard pet.scope == scope else { return }
            pet.notice = "Pet display turned off."
            await refreshActivePet()
            await loadPetGallery(force: true)
        } catch {
            guard pet.scope == scope else { return }
            pet.error = error.hermesMessage
        }
    }

    func updatePetScale(_ rawScale: Double) async {
        guard let scope = petWriteScope() else { return }
        let clamped = max(0.1, min(3.0, rawScale))
        pet.scaleValue = clamped
        do {
            let res = try await client.petScale(gatewayId: scope.gatewayId, profile: scope.profile, scale: clamped)
            guard pet.scope == scope else { return }
            pet.scaleValue = res.scale
            if case .loaded(var info) = pet.infoLoad {
                info.scale = res.scale
                pet.infoLoad = .loaded(info)
            }
        } catch {
            guard pet.scope == scope else { return }
            pet.error = error.hermesMessage
        }
    }

    func commitPetRename(slug: String, name: String) async {
        guard let scope = petWriteScope() else {
            pet.error = "Gateway disconnected."
            return
        }
        let clean = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else {
            pet.error = "Enter a name for the pet."
            return
        }
        pet.busy = true
        pet.error = nil
        defer { pet.busy = false }
        do {
            let outcome = try await client.petRename(gatewayId: scope.gatewayId, profile: scope.profile, slug: slug, name: clean)
            guard pet.scope == scope else { return }
            pet.renameSlug = nil
            pet.renameDraft = ""
            pet.notice = "Renamed pet to \(outcome.displayName ?? clean)."
            await refreshActivePet()
            await loadPetGallery(force: true)
        } catch {
            guard pet.scope == scope else { return }
            pet.error = error.hermesMessage
        }
    }

    func requestRemovePet(_ entry: PetGalleryEntry) {
        pet.error = nil
        pet.notice = nil
        pet.pendingRemove = .removePet(slug: entry.slug, displayName: entry.displayName, generated: entry.generated)
    }

    func confirmRemovePet(_ action: PetConfirmAction) async {
        pet.pendingRemove = nil
        guard let scope = petWriteScope() else {
            pet.error = "Gateway disconnected before removing pet."
            return
        }
        guard case .removePet(let slug, let displayName, _) = action else { return }
        pet.busy = true
        pet.error = nil
        pet.notice = nil
        defer { pet.busy = false }
        do {
            _ = try await client.petRemove(gatewayId: scope.gatewayId, profile: scope.profile, slug: slug)
            guard pet.scope == scope else { return }
            if pet.genHatchedPreview?.slug == slug {
                pet.genHatchedPreview = nil
            }
            pet.notice = "Removed \(displayName)."
            await refreshActivePet()
            await loadPetGallery(force: true)
        } catch {
            guard pet.scope == scope else { return }
            pet.error = error.hermesMessage
        }
    }

    func exportPetArchive(_ slug: String) async -> PetExportOutcome? {
        guard let scope = petWriteScope() else {
            pet.error = "Gateway disconnected."
            return nil
        }
        pet.busy = true
        pet.error = nil
        defer { pet.busy = false }
        do {
            let outcome = try await client.petExport(gatewayId: scope.gatewayId, profile: scope.profile, slug: slug)
            guard pet.scope == scope else { return nil }
            return outcome
        } catch {
            guard pet.scope == scope else { return nil }
            pet.error = error.hermesMessage
            return nil
        }
    }

    func startPetGenerate() async {
        guard let scope = petWriteScope() else {
            pet.error = "Gateway disconnected."
            return
        }
        let cleanPrompt = pet.genPrompt.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanPrompt.isEmpty else {
            pet.error = "Enter a prompt describing the pet you want to generate."
            return
        }
        petTasks.generateRunId &+= 1
        let runId = petTasks.generateRunId
        pet.genGenerating = true
        pet.genDrafts = []
        pet.genToken = nil
        pet.genHatchedPreview = nil
        pet.error = nil
        pet.notice = nil
        defer {
            if petTasks.generateRunId == runId {
                pet.genGenerating = false
            }
        }
        do {
            let provider = pet.genProvider.isEmpty ? nil : pet.genProvider
            let outcome = try await client.petGenerate(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                prompt: cleanPrompt,
                referenceImage: nil,
                count: 4,
                style: pet.genStyle,
                provider: provider
            )
            guard petTasks.generateRunId == runId, pet.scope == scope else { return }
            pet.genToken = outcome.token
            pet.genDrafts = outcome.drafts
            pet.genSelectedIndex = outcome.drafts.first?.index ?? 0
            if pet.genHatchName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                pet.genHatchName = cleanPrompt.split(separator: " ").prefix(2).joined(separator: " ")
            }
        } catch {
            guard petTasks.generateRunId == runId, pet.scope == scope else { return }
            pet.error = error.hermesMessage
        }
    }

    func startPetHatch() async {
        guard let scope = petWriteScope(), let token = pet.genToken, !token.isEmpty else {
            pet.error = "Generate and choose a base draft first."
            return
        }
        let cleanName = pet.genHatchName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanName.isEmpty else {
            pet.error = "Enter a name for the hatched pet."
            return
        }
        petTasks.hatchRunId &+= 1
        let runId = petTasks.hatchRunId
        let cancelToken = UUID().uuidString
        pet.genCancelToken = cancelToken
        pet.genHatching = true
        pet.genHatchStage = .row(state: "idle", done: nil, total: nil)
        pet.error = nil
        pet.notice = nil
        defer {
            if petTasks.hatchRunId == runId {
                pet.genHatching = false
                pet.genHatchStage = nil
                pet.genCancelToken = nil
            }
        }
        do {
            let provider = pet.genProvider.isEmpty ? nil : pet.genProvider
            let desc = pet.genHatchDescription.trimmingCharacters(in: .whitespacesAndNewlines)
            let prompt = pet.genPrompt.trimmingCharacters(in: .whitespacesAndNewlines)
            let outcome = try await client.petHatch(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                token: token,
                name: cleanName,
                cancelToken: cancelToken,
                index: pet.genSelectedIndex,
                description: desc.isEmpty ? nil : desc,
                prompt: prompt.isEmpty ? nil : prompt,
                style: pet.genStyle,
                provider: provider
            )
            guard petTasks.hatchRunId == runId, pet.scope == scope else { return }
            pet.genHatchedPreview = outcome
            pet.notice = "Hatched \(outcome.displayName)! Click Adopt to show it."
            await loadPetGallery(force: true)
        } catch {
            guard petTasks.hatchRunId == runId, pet.scope == scope else { return }
            pet.error = error.hermesMessage
        }
    }

    func cancelPetGeneration() async {
        let token = pet.genCancelToken ?? pet.genToken
        petTasks.generateRunId &+= 1
        petTasks.hatchRunId &+= 1
        pet.genGenerating = false
        pet.genHatching = false
        pet.genHatchStage = nil
        guard let scope = petWriteScope() else { return }
        _ = try? await client.petCancel(gatewayId: scope.gatewayId, profile: scope.profile, token: token)
    }

    func handlePetGatewayEvent(gatewayId: String, type: String, payloadJson: String) {
        switch type {
        case "pet.changed":
            guard pet.scope?.gatewayId == gatewayId || pet.scope == nil else { return }
            if let meta = try? parsePetChangedEvent(payloadJson: payloadJson) {
                if let scale = meta.scale { pet.scaleValue = scale }
                if !meta.enabled, petTasks.inFlightRefresh == nil, case .loaded(var existing) = pet.infoLoad {
                    existing.enabled = false
                    pet.infoLoad = .loaded(existing)
                    return
                }
            }
            let lifecycle = lifecycleGeneration
            petTasks.refreshTask?.cancel()
            petTasks.refreshTask = Task { @MainActor [weak self] in
                guard let self, !Task.isCancelled, self.isLifecycleActive(lifecycle) else { return }
                await self.refreshActivePet()
            }
        case "pet.generate.progress":
            guard pet.genGenerating, pet.scope?.gatewayId == gatewayId,
                  let evt = try? parsePetGenerateProgressEvent(payloadJson: payloadJson)
            else { return }
            if pet.genToken == nil || pet.genToken?.isEmpty == true {
                pet.genToken = evt.token
            }
            if let idx = evt.index, let uri = evt.dataUri, !uri.isEmpty,
               !pet.genDrafts.contains(where: { $0.index == idx }) {
                pet.genDrafts.append(PetDraftEntry(index: idx, dataUri: uri))
                pet.genDrafts.sort { $0.index < $1.index }
            }
        case "pet.hatch.progress":
            guard pet.genHatching, pet.scope?.gatewayId == gatewayId,
                  let evt = try? parsePetHatchProgressEvent(payloadJson: payloadJson)
            else { return }
            switch evt.event {
            case "row":
                let state = evt.state ?? "sprite"
                let done = evt.done.flatMap(Int.init)
                let total = evt.total.flatMap(Int.init)
                pet.genHatchStage = .row(state: state, done: done, total: total)
            case "compose":
                pet.genHatchStage = .compose
            case "save":
                pet.genHatchStage = .save
            default:
                break
            }
        default:
            break
        }
    }

    func startPetPollingIfNeeded() {
        guard !isShutDown, petTasks.pollTask == nil, petScopeOptions.first != nil else { return }
        let lifecycle = lifecycleGeneration
        petTasks.pollTask = Task { @MainActor [weak self] in
            while let self, !Task.isCancelled, self.isLifecycleActive(lifecycle) {
                try? await Task.sleep(for: .seconds(30))
                guard !Task.isCancelled, self.isLifecycleActive(lifecycle) else { break }
                if self.isAppActive, let scope = self.pet.scope, self.isConnected(scope.gatewayId) {
                    await self.refreshActivePet()
                }
            }
        }
    }

    func resetPetOnDisconnect(gatewayId: String? = nil) {
        if let gatewayId {
            guard pet.scope?.gatewayId == gatewayId else { return }
        }
        petTasks.cancelAll()
        pet.scope = nil
        pet.infoLoad = nil
        pet.galleryLoad = nil
        pet.thumbnails = [:]
        pet.generateStatus = nil
        pet.genGenerating = false
        pet.genHatching = false
        pet.genHatchStage = nil
        pet.pendingRemove = nil
        pet.renameSlug = nil
        pet.transientBeat = nil
    }
}
