import Foundation
import HermesCore

/// One persisted local attachment file belonging to a local draft (stored in app-private
/// excluded-from-backup storage until the draft is sent, discarded, or expired).
struct PersistedDraftAttachment: Codable, Equatable, Sendable {
    let id: UUID
    let filename: String
    let mime: String
    let fileNameOnDisk: String
}

/// Serializable `PromptAttachment` row cached after a draft's Upload step succeeds so retrying a
/// failed Submit never re-uploads files.
struct PersistedPromptAttachment: Codable, Equatable, Sendable {
    let path: String
    let mime: String
}

/// Cached attachment upload result for a draft.
struct PersistedUploadedBatch: Codable, Equatable, Sendable {
    let rows: [PersistedPromptAttachment]
    let references: [String]
    let notes: [String]
}

/// One send of a draft's first message whose receipt has not come: what went out, and how many
/// copies of that text the session held before. The gateway has it once there is one more. Kept
/// with the draft, so a retry after a restart of the app still knows.
struct DraftTry: Codable, Equatable, Sendable {
    let text: String
    /// The files by name and content (their ids change when a draft is opened again; a corrected
    /// file can have the name and the size of the first).
    let files: [String]
    let copiesBefore: Int

    init(text: String, files: [ComposerAttachment], copiesBefore: Int) {
        self.text = text
        self.files = Self.keys(files)
        self.copiesBefore = copiesBefore
    }

    func sent(_ text: String, _ files: [ComposerAttachment]) -> Bool {
        self.text == text && self.files == Self.keys(files)
    }

    private static func keys(_ files: [ComposerAttachment]) -> [String] {
        files.map { "\($0.filename)/\($0.data.count)/\(digest($0.data))" }
    }

    /// FNV-1a over 8-byte words: tells two files apart, no more (CryptoKit is not on Linux).
    private static func digest(_ data: Data) -> UInt64 {
        data.withUnsafeBytes { bytes in
            var hash: UInt64 = 0xcbf2_9ce4_8422_2325
            let words = bytes.count / 8
            for i in 0..<words {
                hash = (hash ^ bytes.loadUnaligned(fromByteOffset: i * 8, as: UInt64.self)) &* 0x0000_0100_0000_01b3
            }
            for i in (words * 8)..<bytes.count { hash = (hash ^ UInt64(bytes[i])) &* 0x0000_0100_0000_01b3 }
            return hash
        }
    }
}

/// One locally persisted draft stored on-device (per gateway, 7-day TTL).
struct PersistedDraftRecord: Codable, Equatable, Sendable {
    let id: String
    let gatewayId: String
    let profile: String
    let projectId: String?
    let projectLabel: String?
    let cwd: String?
    let model: String?
    let provider: String?
    let reasoning: String?
    let fast: Bool?
    let text: String
    let attachmentCount: UInt32
    let updatedAtSecs: UInt64
    let createRequestId: String
    let createdSessionId: String?
    let failedStep: String?
    let attachments: [PersistedDraftAttachment]
    let uploadedBatch: PersistedUploadedBatch?
    let lastTry: DraftTry?

    init(
        id: String,
        gatewayId: String,
        profile: String,
        projectId: String?,
        projectLabel: String?,
        cwd: String?,
        model: String?,
        provider: String?,
        reasoning: String?,
        fast: Bool?,
        text: String,
        attachmentCount: UInt32,
        updatedAtSecs: UInt64,
        createRequestId: String = UUID().uuidString,
        createdSessionId: String? = nil,
        failedStep: String? = nil,
        attachments: [PersistedDraftAttachment] = [],
        uploadedBatch: PersistedUploadedBatch? = nil,
        lastTry: DraftTry? = nil
    ) {
        self.id = id
        self.gatewayId = gatewayId
        self.profile = profile
        self.projectId = projectId
        self.projectLabel = projectLabel
        self.cwd = cwd
        self.model = model
        self.provider = provider
        self.reasoning = reasoning
        self.fast = fast
        self.text = text
        self.attachmentCount = attachmentCount
        self.updatedAtSecs = updatedAtSecs
        self.createRequestId = createRequestId
        self.createdSessionId = createdSessionId
        self.failedStep = failedStep
        self.attachments = attachments
        self.uploadedBatch = uploadedBatch
        self.lastTry = lastTry
    }

    private enum CodingKeys: String, CodingKey {
        case id, gatewayId, profile, projectId, projectLabel, cwd
        case model, provider, reasoning, fast, text, attachmentCount, updatedAtSecs
        case createRequestId, createdSessionId, failedStep, attachments, uploadedBatch, lastTry
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        gatewayId = try c.decode(String.self, forKey: .gatewayId)
        profile = try c.decode(String.self, forKey: .profile)
        projectId = try c.decodeIfPresent(String.self, forKey: .projectId)
        projectLabel = try c.decodeIfPresent(String.self, forKey: .projectLabel)
        cwd = try c.decodeIfPresent(String.self, forKey: .cwd)
        model = try c.decodeIfPresent(String.self, forKey: .model)
        provider = try c.decodeIfPresent(String.self, forKey: .provider)
        reasoning = try c.decodeIfPresent(String.self, forKey: .reasoning)
        fast = try c.decodeIfPresent(Bool.self, forKey: .fast)
        text = try c.decode(String.self, forKey: .text)
        let decodedAttachments = try c.decodeIfPresent([PersistedDraftAttachment].self, forKey: .attachments) ?? []
        attachments = decodedAttachments
        attachmentCount = try c.decodeIfPresent(UInt32.self, forKey: .attachmentCount) ?? UInt32(decodedAttachments.count)
        updatedAtSecs = try c.decode(UInt64.self, forKey: .updatedAtSecs)
        createRequestId = try c.decodeIfPresent(String.self, forKey: .createRequestId) ?? UUID().uuidString
        createdSessionId = try c.decodeIfPresent(String.self, forKey: .createdSessionId)
        failedStep = try c.decodeIfPresent(String.self, forKey: .failedStep)
        uploadedBatch = try c.decodeIfPresent(PersistedUploadedBatch.self, forKey: .uploadedBatch)
        lastTry = try c.decodeIfPresent(DraftTry.self, forKey: .lastTry)
    }

    var parsedFailedStep: DraftSendStep? {
        switch failedStep {
        case "create": return .create
        case "upload": return .upload
        case "submit": return .submit
        default: return nil
        }
    }

    static func encodeStep(_ step: DraftSendStep?) -> String? {
        switch step {
        case .create: return "create"
        case .upload: return "upload"
        case .submit: return "submit"
        case nil: return nil
        }
    }
}

/// On-device JSON + attachment file store for local drafts (injectable directory for Linux/XCTest).
struct LocalDraftStore: Sendable {
    let fileURL: URL?

    init(directory: URL? = nil) {
        if let directory {
            self.fileURL = directory.appendingPathComponent("local-drafts-v1.json")
        } else {
            let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            self.fileURL = base?.appendingPathComponent("local-drafts-v1.json")
        }
    }

    var attachmentsRootURL: URL? {
        fileURL?.deletingLastPathComponent().appendingPathComponent("draft-attachments", isDirectory: true)
    }

    func read() -> [PersistedDraftRecord] {
        guard let url = fileURL, let data = try? Data(contentsOf: url) else { return [] }
        return (try? JSONDecoder().decode([PersistedDraftRecord].self, from: data)) ?? []
    }

    func write(_ records: [PersistedDraftRecord], fileManager: FileManager = .default) {
        guard let url = fileURL else { return }
        if records.isEmpty {
            try? fileManager.removeItem(at: url)
            return
        }
        try? fileManager.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        guard let data = try? JSONEncoder().encode(records) else { return }
        try? data.write(to: url, options: [.atomic])
        ShareAppGroup.protectFile(at: url, fileManager: fileManager)
    }

    func syncAttachments(
        _ items: [ComposerAttachment],
        for draftId: String,
        fileManager: FileManager = .default
    ) -> [PersistedDraftAttachment] {
        guard let root = attachmentsRootURL else { return [] }
        let dir = root.appendingPathComponent(draftId, isDirectory: true)
        if items.isEmpty {
            try? fileManager.removeItem(at: dir)
            return []
        }
        try? fileManager.createDirectory(at: dir, withIntermediateDirectories: true)
        ShareAppGroup.protectFile(at: dir, fileManager: fileManager)
        var keepNames = Set<String>()
        var persisted: [PersistedDraftAttachment] = []
        for item in items {
            let diskName = item.id.uuidString
            keepNames.insert(diskName)
            let target = dir.appendingPathComponent(diskName)
            if !fileManager.fileExists(atPath: target.path) {
                if (try? item.data.write(to: target, options: [.atomic])) == nil { continue }
                ShareAppGroup.protectFile(at: target, fileManager: fileManager)
            }
            persisted.append(
                PersistedDraftAttachment(
                    id: item.id,
                    filename: item.filename,
                    mime: item.mime,
                    fileNameOnDisk: diskName
                )
            )
        }
        if let existing = try? fileManager.contentsOfDirectory(atPath: dir.path) {
            for name in existing where !keepNames.contains(name) {
                try? fileManager.removeItem(at: dir.appendingPathComponent(name))
            }
        }
        return persisted
    }

    func loadAttachments(
        _ items: [PersistedDraftAttachment],
        for draftId: String
    ) -> [ComposerAttachment] {
        guard let root = attachmentsRootURL else { return [] }
        let dir = root.appendingPathComponent(draftId, isDirectory: true)
        return items.compactMap { item in
            let url = dir.appendingPathComponent(item.fileNameOnDisk)
            guard let data = try? Data(contentsOf: url) else { return nil }
            return ComposerAttachment(filename: item.filename, data: data, mime: item.mime)
        }
    }

    func deleteAttachments(for draftId: String, fileManager: FileManager = .default) {
        guard let root = attachmentsRootURL else { return }
        let dir = root.appendingPathComponent(draftId, isDirectory: true)
        try? fileManager.removeItem(at: dir)
    }
}

extension String {
    var nilIfEmpty: String? { isEmpty ? nil : self }
}

extension HermesAppModel {
    /// Load locally persisted drafts and prune any empty or expired (> 7 days) ones.
    func loadPersistedDrafts(now: Date = Date()) {
        let records = localDraftStore.read()
        guard !records.isEmpty else { return }
        let nowSecs = UInt64(max(0, now.timeIntervalSince1970))
        let inputs = records.map { rec in
            DraftSummaryInput(
                id: rec.id,
                gatewayId: rec.gatewayId,
                profile: rec.profile,
                botLabel: draftBotLabel(gatewayId: rec.gatewayId, profile: rec.profile),
                projectId: rec.projectId,
                projectLabel: rec.projectLabel,
                text: rec.text,
                attachmentCount: rec.attachmentCount,
                updatedAtSecs: rec.updatedAtSecs
            )
        }
        let expired = Set(draftPruneExpiredIds(drafts: inputs, nowSecs: nowSecs))
        for rec in records where expired.contains(rec.id) {
            localDraftStore.deleteAttachments(for: rec.id)
        }
        persistedDrafts = Dictionary(
            uniqueKeysWithValues: records.filter { !expired.contains($0.id) }.map { ($0.id, $0) }
        )
        if !expired.isEmpty {
            localDraftStore.write(Array(persistedDrafts.values))
        }
    }

    /// Visible local draft rows for `gatewayId` (shaped by core `draftListRows`).
    func draftRows(for gatewayId: String, now: Date = Date()) -> [DraftListRow] {
        let nowSecs = UInt64(max(0, now.timeIntervalSince1970))
        let inputs = persistedDrafts.values.map { rec in
            DraftSummaryInput(
                id: rec.id,
                gatewayId: rec.gatewayId,
                profile: rec.profile,
                botLabel: draftBotLabel(gatewayId: rec.gatewayId, profile: rec.profile),
                projectId: rec.projectId,
                projectLabel: rec.projectLabel,
                text: rec.text,
                attachmentCount: rec.attachmentCount,
                updatedAtSecs: rec.updatedAtSecs
            )
        }
        return draftListRows(drafts: inputs, gatewayId: gatewayId, nowSecs: nowSecs)
    }

    /// Persist `tabId` if it has text, attachments, or a created session id; remove it if empty.
    func savePersistedDraft(for tabId: ChatTab.ID, now: Date = Date()) {
        guard let tab = tabs.first(where: { $0.id == tabId }), tab.sessionId == nil || draftPhases[tabId] != nil else {
            return
        }
        let recordId = tabDraftRecordIds[tabId] ?? tab.id.uuidString
        tabDraftRecordIds[tabId] = recordId
        let createReqId = tabDraftCreateRequestIds[tabId] ?? {
            let id = UUID().uuidString
            tabDraftCreateRequestIds[tabId] = id
            return id
        }()
        let text = drafts[tabId] ?? ""
        let currentAttachments = attachments[tabId] ?? []
        let attCount = UInt32(currentAttachments.count)
        let phase = draftPhases[tabId] ?? .draft
        let createdSessionId: String? = tab.sessionId ?? {
            switch phase {
            case .uploading(let sid), .submitting(let sid), .live(let sid):
                return sid
            case .failed(_, let sid, _):
                return sid
            case .draft, .creating:
                return nil
            }
        }()
        let failedStep: DraftSendStep? = {
            switch phase {
            case .failed(let step, _, _): return step
            case .uploading: return .upload
            case .submitting: return .submit
            case .draft, .creating, .live: return nil
            }
        }()
        if !draftHasContent(text: text, attachmentCount: attCount) && createdSessionId == nil {
            persistedDrafts.removeValue(forKey: recordId)
            localDraftStore.deleteAttachments(for: recordId)
        } else {
            let savedAttachments = localDraftStore.syncAttachments(currentAttachments, for: recordId)
            persistedDrafts[recordId] = PersistedDraftRecord(
                id: recordId,
                gatewayId: tab.gatewayId,
                profile: tab.profile,
                projectId: tab.projectId,
                projectLabel: tab.projectLabel,
                cwd: tab.cwd,
                model: tab.draft.model,
                provider: tab.draft.provider,
                reasoning: tab.draft.reasoning,
                fast: tab.draft.fast,
                text: text,
                attachmentCount: UInt32(savedAttachments.count),
                updatedAtSecs: UInt64(max(0, now.timeIntervalSince1970)),
                createRequestId: createReqId,
                createdSessionId: createdSessionId,
                failedStep: PersistedDraftRecord.encodeStep(failedStep),
                attachments: savedAttachments,
                uploadedBatch: tabDraftUploadedBatches[tabId],
                lastTry: draftTries[tabId]
            )
        }
        localDraftStore.write(Array(persistedDrafts.values))
    }

    /// Called when the user leaves a draft tab: empty drafts vanish; non-empty drafts persist.
    func leaveDraft(_ tabId: ChatTab.ID, now: Date = Date()) {
        guard let tab = tabs.first(where: { $0.id == tabId }), tab.sessionId == nil || draftPhases[tabId] != nil else {
            return
        }
        if let phase = draftPhases[tabId], draftIsSending(phase: phase) { return }
        let text = drafts[tabId] ?? ""
        let attCount = UInt32((attachments[tabId] ?? []).count)
        let hasCreatedSession = tab.sessionId != nil || {
            if case .failed(_, let sid, _) = draftPhases[tabId], sid != nil { return true }
            return false
        }()
        if !draftHasContent(text: text, attachmentCount: attCount) && !hasCreatedSession {
            if let recordId = tabDraftRecordIds.removeValue(forKey: tabId) {
                persistedDrafts.removeValue(forKey: recordId)
                localDraftStore.deleteAttachments(for: recordId)
                localDraftStore.write(Array(persistedDrafts.values))
            }
            tabDraftCreateRequestIds.removeValue(forKey: tabId)
            tabDraftUploadedBatches.removeValue(forKey: tabId)
            draftPhases.removeValue(forKey: tabId)
            closeTab(tabId)
        } else {
            savePersistedDraft(for: tabId, now: now)
        }
    }

    /// Reopen a persisted local draft from "Drafts · only on this device".
    @discardableResult
    func reopenDraft(id: String) -> ChatTab.ID? {
        if let existing = tabDraftRecordIds.first(where: { $0.value == id })?.key,
           tabs.contains(where: { $0.id == existing }) {
            select(existing)
            composerFocusRequest = existing
            return existing
        }
        guard let rec = persistedDrafts[id] else { return nil }
        var tab = ChatTab(gatewayId: rec.gatewayId, profile: rec.profile)
        tab.sessionId = rec.createdSessionId
        tab.cwd = rec.cwd
        tab.projectId = rec.projectId
        tab.projectLabel = rec.projectLabel
        tab.draft = CreateSessionOptions(
            model: rec.model,
            provider: rec.provider,
            reasoning: rec.reasoning,
            fast: rec.fast,
            cwd: rec.cwd,
            projectId: rec.projectId
        )
        appendDraftTab(tab)
        tabDraftRecordIds[tab.id] = rec.id
        tabDraftCreateRequestIds[tab.id] = rec.createRequestId
        if let uploaded = rec.uploadedBatch {
            tabDraftUploadedBatches[tab.id] = uploaded
        }
        draftTries[tab.id] = rec.lastTry
        let restoredAttachments = localDraftStore.loadAttachments(rec.attachments, for: rec.id)
        if !restoredAttachments.isEmpty {
            setTabAttachments(tab.id, restoredAttachments)
        }
        let attachmentsUploaded = rec.uploadedBatch != nil
        draftPhases[tab.id] = draftRestorePhase(
            createdSessionId: rec.createdSessionId,
            failedStep: rec.parsedFailedStep,
            attachmentsUploaded: attachmentsUploaded
        )
        if !rec.text.isEmpty {
            setDraftText(tab.id, rec.text)
        }
        select(tab.id)
        composerFocusRequest = tab.id
        return tab.id
    }

    /// Discard a local draft (removes from Drafts list, deletes attachment files, and closes tab).
    func discardDraft(id: String) {
        persistedDrafts.removeValue(forKey: id)
        localDraftStore.deleteAttachments(for: id)
        localDraftStore.write(Array(persistedDrafts.values))
        if let tabId = tabDraftRecordIds.first(where: { $0.value == id })?.key {
            tabDraftRecordIds.removeValue(forKey: tabId)
            tabDraftCreateRequestIds.removeValue(forKey: tabId)
            tabDraftUploadedBatches.removeValue(forKey: tabId)
            draftPhases.removeValue(forKey: tabId)
            draftJustPromoted.remove(tabId)
            setDraftText(tabId, nil)
            removeAttachments(tabId)
            closeTab(tabId)
        }
    }

    /// Purge all persisted and in-memory drafts belonging to a removed gateway.
    func removeDrafts(forGateway gatewayId: String, removedTabIds: Set<ChatTab.ID>) {
        for tabId in removedTabIds {
            draftPhases.removeValue(forKey: tabId)
            draftJustPromoted.remove(tabId)
            draftTries.removeValue(forKey: tabId)
            tabDraftRecordIds.removeValue(forKey: tabId)
            tabDraftCreateRequestIds.removeValue(forKey: tabId)
            tabDraftUploadedBatches.removeValue(forKey: tabId)
        }
        let matchingIds = persistedDrafts.values.filter { $0.gatewayId == gatewayId }.map(\.id)
        if !matchingIds.isEmpty {
            for id in matchingIds {
                persistedDrafts.removeValue(forKey: id)
                localDraftStore.deleteAttachments(for: id)
            }
            localDraftStore.write(Array(persistedDrafts.values))
        }
    }

    private func draftBotLabel(gatewayId: String, profile: String) -> String {
        let name = profile.trimmingCharacters(in: .whitespacesAndNewlines)
        if name.isEmpty || name.caseInsensitiveCompare("default") == .orderedSame {
            return "Hermes"
        }
        if let match = sidebar[gatewayId]?.first(where: { $0.profile.name.caseInsensitiveCompare(name) == .orderedSame })?.profile,
           let display = match.displayName?.trimmingCharacters(in: .whitespacesAndNewlines),
           !display.isEmpty {
            return display
        }
        return name
    }
}
