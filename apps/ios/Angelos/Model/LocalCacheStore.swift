import Foundation
import HermesCore

/// Bounded in-memory and disk cache for sidebars and chat transcripts so launching the app and
/// switching/reopening chats render immediately while live gateway sync catches up in the background.
final class LocalCacheStore: @unchecked Sendable {
    private let baseDir: URL?
    private let ioQueue = DispatchQueue(label: "angelos.local-cache.io", qos: .utility)
    private let lock = NSLock()
    private var memorySidebars: [String: [ProfileSessions]] = [:]
    typealias CachedChat = (snapshot: SessionSnapshot, failure: TurnFailure?)
    private var memorySnapshots: [SessionRef: CachedChat] = [:]
    private var snapshotLRU: [SessionRef] = []
    private let maxMemorySnapshots = 24
    private let maxDiskSnapshots = 48

    init(directory: URL?) {
        self.baseDir = directory
    }

    static func defaultDirectory() -> URL {
        let base = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        return base
            .appendingPathComponent("tech.route.angelos", isDirectory: true)
            .appendingPathComponent("cache-v1", isDirectory: true)
    }

    // MARK: - Sidebar

    func loadSidebar(gatewayId: String) -> [ProfileSessions]? {
        lock.lock()
        if let hit = memorySidebars[gatewayId] {
            lock.unlock()
            return hit
        }
        lock.unlock()

        guard let url = sidebarURL(gatewayId: gatewayId),
              let data = try? Data(contentsOf: url),
              let cached = try? JSONDecoder().decode([CachedProfileSessions].self, from: data)
        else { return nil }

        let decoded = cached.map { $0.toCore() }
        lock.lock()
        memorySidebars[gatewayId] = decoded
        lock.unlock()
        return decoded
    }

    func saveSidebar(_ groups: [ProfileSessions], gatewayId: String) {
        lock.lock()
        memorySidebars[gatewayId] = groups
        lock.unlock()

        guard let url = sidebarURL(gatewayId: gatewayId) else { return }
        let dto = groups.map(CachedProfileSessions.init)
        ioQueue.async {
            Self.writeJSON(dto, to: url)
        }
    }

    func removeGateway(_ gatewayId: String) {
        lock.lock()
        memorySidebars.removeValue(forKey: gatewayId)
        for ref in Array(memorySnapshots.keys) where ref.gatewayId == gatewayId {
            memorySnapshots.removeValue(forKey: ref)
            snapshotLRU.removeAll { $0 == ref }
        }
        lock.unlock()

        guard let baseDir else { return }
        let sidebarFile = sidebarURL(gatewayId: gatewayId)
        let prefix = "\(Self.safeFilename(gatewayId))__"
        ioQueue.async {
            if let sidebarFile { try? FileManager.default.removeItem(at: sidebarFile) }
            let sessionsDir = baseDir.appendingPathComponent("sessions", isDirectory: true)
            if let items = try? FileManager.default.contentsOfDirectory(at: sessionsDir, includingPropertiesForKeys: nil) {
                for item in items where item.lastPathComponent.hasPrefix(prefix) {
                    try? FileManager.default.removeItem(at: item)
                }
            }
        }
    }

    // MARK: - Session Snapshots

    func loadSession(_ ref: SessionRef) -> SessionSnapshot? { loadChat(ref)?.snapshot }

    func loadChat(_ ref: SessionRef) -> CachedChat? {
        lock.lock()
        if let hit = memorySnapshots[ref] {
            touchLRULocked(ref)
            lock.unlock()
            return hit
        }
        lock.unlock()

        guard let url = sessionURL(ref),
              let data = try? Data(contentsOf: url),
              let dto = try? JSONDecoder().decode(CachedSessionSnapshot.self, from: data)
        else { return nil }

        let snapshot: CachedChat = (dto.toCore(), dto.failure.flatMap { decodeTurnFailure(json: $0) })
        lock.lock()
        storeInMemoryLocked(snapshot, for: ref)
        lock.unlock()
        return snapshot
    }

    func updateFailure(after event: SessionEvent, state: SessionState) {
        switch event {
        case .messageComplete(_, let status, _, let error, _, _, let reason)
            where status == "error" || error?.isEmpty == false || reason != nil:
            if let failure = state.lastFailure { saveFailedTurn(state, failure: failure) }
        case .messageStart, .messageComplete:
            clearFailure(for: state.ref, profile: state.profile)
        default: break
        }
    }

    /// Clear a cached failure on the next prompt or successful completion, including
    /// after an LRU eviction. Reuse the snapshot so the transcript remains available.
    private func clearFailure(for ref: SessionRef, profile: String) {
        lock.lock()
        let hit = memorySnapshots[ref]
        lock.unlock()
        if let hit {
            if hit.failure != nil, hit.snapshot.profile == profile {
                saveSession(hit.snapshot, for: ref)
            }
        } else if let url = sessionURL(ref) {
            ioQueue.async {
                guard let data = try? Data(contentsOf: url),
                      var dto = try? JSONDecoder().decode(CachedSessionSnapshot.self, from: data),
                      dto.profile == profile, dto.failure != nil else { return }
                dto.failure = nil
                Self.writeJSON(dto, to: url)
            }
        }
    }

    // Gateway snapshots predate the streamed turn. Append its messages to the cached
    // history so the safety copy and the local card are restored together.
    func saveFailedTurn(_ state: SessionState, failure: TurnFailure) {
        lock.lock()
        let cached = memorySnapshots[state.ref]?.snapshot
        lock.unlock()
        var snapshot = SessionSnapshot(sessionId: state.ref.sessionId, storedSessionId: state.storedSessionId,
            profile: state.profile, running: false, revision: nil, executionGeneration: nil,
            messageCount: nil, messages: [], pending: [], info: state.info)
        let messages = state.entries.compactMap { entry -> ChatMessage? in
            if case .message(let m) = entry { return m }
            return nil
        }
        var start = 0
        if let cached, cached.profile == state.profile,
           let last = cached.messages.last(where: { $0.role == "assistant" || $0.role == "user" }),
           let index = messages.lastIndex(where: { m in
               if let id = last.rowId { return m.rowId == id }
               return m.date.timeIntervalSince1970 == last.timestamp && m.text == last.text
           }) {
            snapshot.messages = cached.messages
            start = index + 1
        }
        snapshot.messages += messages.dropFirst(start).map { m in
            TranscriptMessage(role: m.role == .user ? "user" : "assistant", text: m.text, reasoning: m.reasoning,
                toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: m.date.timeIntervalSince1970,
                rowId: m.rowId, displayKind: nil, toolContext: nil, inlineDiff: nil)
        }
        saveSession(snapshot, for: state.ref, failure: failure)
    }

    func saveSession(_ snapshot: SessionSnapshot, for ref: SessionRef, failure: TurnFailure? = nil) {
        lock.lock()
        storeInMemoryLocked((snapshot, failure), for: ref)
        lock.unlock()

        guard let url = sessionURL(ref), let baseDir else { return }
        // Keep the newest 200 transcript rows per cached session to bound disk & load cost.
        let dto = CachedSessionSnapshot(snapshot, maxMessages: 200, failure: failure)
        let maxDisk = maxDiskSnapshots
        ioQueue.async {
            Self.writeJSON(dto, to: url)
            Self.pruneSessionsIfNeeded(in: baseDir.appendingPathComponent("sessions", isDirectory: true), limit: maxDisk)
        }
    }

    func removeSession(_ ref: SessionRef) {
        lock.lock()
        memorySnapshots.removeValue(forKey: ref)
        snapshotLRU.removeAll { $0 == ref }
        lock.unlock()

        guard let url = sessionURL(ref) else { return }
        ioQueue.async {
            try? FileManager.default.removeItem(at: url)
        }
    }

    /// Wait deterministically until all previously enqueued disk writes/removals finish.
    func flush() {
        ioQueue.sync {}
    }

    // MARK: - Settings ▸ Storage

    /// The bytes the cache takes on this device, once the writes already queued are done; 0 with
    /// no folder.
    func diskBytes() -> Int64 {
        guard let baseDir else { return 0 }
        return ioQueue.sync { DeviceFolder.size(baseDir) }
    }

    /// Clear cached chats: every cached list and chat goes, from memory and from disk, and the
    /// bytes it freed come back. Writes queued before it land first and go with the rest; what is
    /// saved after it is kept again, as chats are opened.
    func clear() -> Int64 {
        lock.lock()
        memorySidebars.removeAll()
        memorySnapshots.removeAll()
        snapshotLRU.removeAll()
        lock.unlock()
        guard let baseDir else { return 0 }
        return ioQueue.sync { DeviceFolder.clear(baseDir) }
    }

    // MARK: - Helpers

    private func storeInMemoryLocked(_ snapshot: CachedChat, for ref: SessionRef) {
        memorySnapshots[ref] = snapshot
        touchLRULocked(ref)
        while snapshotLRU.count > maxMemorySnapshots {
            let evicted = snapshotLRU.removeFirst()
            memorySnapshots.removeValue(forKey: evicted)
        }
    }

    private func touchLRULocked(_ ref: SessionRef) {
        if let idx = snapshotLRU.firstIndex(of: ref) {
            snapshotLRU.remove(at: idx)
        }
        snapshotLRU.append(ref)
    }

    private func sidebarURL(gatewayId: String) -> URL? {
        baseDir?
            .appendingPathComponent("sidebars", isDirectory: true)
            .appendingPathComponent("\(Self.safeFilename(gatewayId)).json")
    }

    private func sessionURL(_ ref: SessionRef) -> URL? {
        baseDir?
            .appendingPathComponent("sessions", isDirectory: true)
            .appendingPathComponent("\(Self.safeFilename(ref.gatewayId))__\(Self.safeFilename(ref.sessionId)).json")
    }

    private static func safeFilename(_ raw: String) -> String {
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-_"))
        let cleaned = raw.unicodeScalars.map { allowed.contains($0) ? Character($0) : "_" }
        let str = String(cleaned)
        return str.isEmpty ? "item" : String(str.prefix(80))
    }

    private static func writeJSON<T: Encodable>(_ value: T, to url: URL) {
        do {
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            let data = try JSONEncoder().encode(value)
            #if os(iOS)
            try data.write(to: url, options: [.atomic, .completeFileProtectionUnlessOpen])
            #else
            try data.write(to: url, options: .atomic)
            #endif
        } catch {
            // Cache writes are best-effort and never surface errors to the user.
        }
    }

    private static func pruneSessionsIfNeeded(in dir: URL, limit: Int) {
        guard let urls = try? FileManager.default.contentsOfDirectory(
            at: dir,
            includingPropertiesForKeys: [.contentModificationDateKey],
            options: [.skipsHiddenFiles]
        ), urls.count > limit else { return }
        let sorted = urls.sorted { a, b in
            let da = (try? a.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
            let db = (try? b.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
            return da < db
        }
        for old in sorted.prefix(urls.count - limit) {
            try? FileManager.default.removeItem(at: old)
        }
    }
}

// MARK: - Codable Cache DTOs

private struct CachedProfileSummary: Codable {
    let name: String
    let displayName: String?
    let isDefault: Bool
    let model: String?
    let provider: String?
    let description: String?
    let path: String?
    let hasAvatar: Bool
    let previousNames: [String]

    init(_ p: ProfileSummary) {
        name = p.name
        displayName = p.displayName
        isDefault = p.isDefault
        model = p.model
        provider = p.provider
        description = p.description
        path = p.path
        hasAvatar = p.hasAvatar
        previousNames = p.previousNames
    }

    func toCore() -> ProfileSummary {
        ProfileSummary(
            name: name,
            displayName: displayName,
            isDefault: isDefault,
            model: model,
            provider: provider,
            description: description,
            path: path,
            hasAvatar: hasAvatar,
            previousNames: previousNames
        )
    }
}

private struct CachedSessionSummary: Codable {
    let sessionId: String
    let profile: String
    let title: String?
    let updatedAt: UInt64?
    let startedAt: UInt64?
    let messageCount: UInt32
    let preview: String?
    let model: String?
    let source: String?
    let lineageRootId: String?
    let chatId: String?
    let chatType: String?
    let chatName: String?
    let threadId: String?
    let threadName: String?
    let pinned: Bool
    let unread: Bool
    let archived: Bool
    let ended: Bool

    init(_ s: SessionSummary) {
        sessionId = s.sessionId
        profile = s.profile
        title = s.title
        updatedAt = s.updatedAt
        startedAt = s.startedAt
        messageCount = s.messageCount
        preview = s.preview
        model = s.model
        source = s.source
        lineageRootId = s.lineageRootId
        chatId = s.chatId
        chatType = s.chatType
        chatName = s.chatName
        threadId = s.threadId
        threadName = s.threadName
        pinned = s.pinned
        unread = s.unread
        archived = s.archived
        ended = s.ended
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sessionId = try c.decode(String.self, forKey: .sessionId)
        profile = try c.decode(String.self, forKey: .profile)
        title = try c.decodeIfPresent(String.self, forKey: .title)
        updatedAt = try c.decodeIfPresent(UInt64.self, forKey: .updatedAt)
        startedAt = try c.decodeIfPresent(UInt64.self, forKey: .startedAt)
        messageCount = try c.decode(UInt32.self, forKey: .messageCount)
        preview = try c.decodeIfPresent(String.self, forKey: .preview)
        model = try c.decodeIfPresent(String.self, forKey: .model)
        source = try c.decodeIfPresent(String.self, forKey: .source)
        lineageRootId = try c.decodeIfPresent(String.self, forKey: .lineageRootId)
        chatId = try c.decodeIfPresent(String.self, forKey: .chatId)
        chatType = try c.decodeIfPresent(String.self, forKey: .chatType)
        chatName = try c.decodeIfPresent(String.self, forKey: .chatName)
        threadId = try c.decodeIfPresent(String.self, forKey: .threadId)
        threadName = try c.decodeIfPresent(String.self, forKey: .threadName)
        pinned = try c.decode(Bool.self, forKey: .pinned)
        unread = try c.decode(Bool.self, forKey: .unread)
        archived = try c.decode(Bool.self, forKey: .archived)
        ended = try c.decodeIfPresent(Bool.self, forKey: .ended) ?? false
    }

    func toCore() -> SessionSummary {
        SessionSummary(
            sessionId: sessionId,
            profile: profile,
            title: title,
            updatedAt: updatedAt,
            startedAt: startedAt,
            messageCount: messageCount,
            running: false,
            preview: preview,
            model: model,
            source: source,
            lineageRootId: lineageRootId,
            chatId: chatId,
            chatType: chatType,
            chatName: chatName,
            threadId: threadId,
            threadName: threadName,
            pinned: pinned,
            unread: unread,
            archived: archived,
            ended: ended
        )
    }
}

private struct CachedProfileSessions: Codable {
    let profile: CachedProfileSummary
    let sessions: [CachedSessionSummary]
    let messaging: [CachedSessionSummary]

    init(_ ps: ProfileSessions) {
        profile = CachedProfileSummary(ps.profile)
        sessions = ps.sessions.map(CachedSessionSummary.init)
        messaging = ps.messaging.map(CachedSessionSummary.init)
    }

    func toCore() -> ProfileSessions {
        ProfileSessions(
            profile: profile.toCore(),
            sessions: sessions.map { $0.toCore() },
            error: nil,
            messaging: messaging.map { $0.toCore() },
            messagingError: nil
        )
    }
}

private struct CachedSessionInfo: Codable {
    let model: String?
    let provider: String?
    let reasoningEffort: String?
    let fast: Bool?
    let serviceTier: String?
    let approvalMode: String?
    let yolo: Bool?
    let title: String?
    let cwd: String?
    let profileName: String?
    let contextLength: UInt64?

    init(_ i: SessionInfoUpdate) {
        model = i.model
        provider = i.provider
        reasoningEffort = i.reasoningEffort
        fast = i.fast
        serviceTier = i.serviceTier
        approvalMode = i.approvalMode
        yolo = i.yolo
        title = i.title
        cwd = i.cwd
        profileName = i.profileName
        contextLength = i.contextLength
    }

    func toCore() -> SessionInfoUpdate {
        SessionInfoUpdate(
            model: model,
            provider: provider,
            reasoningEffort: reasoningEffort,
            fast: fast,
            serviceTier: serviceTier,
            approvalMode: approvalMode,
            yolo: yolo,
            running: nil,
            title: title,
            cwd: cwd,
            profileName: profileName,
            contextLength: contextLength
        )
    }
}

private struct CachedTranscriptMessage: Codable {
    let role: String
    let text: String
    let reasoning: String?
    let toolName: String?
    let toolCallId: String?
    let toolArgs: String?
    let timestamp: Double?
    let rowId: Int64?
    let displayKind: String?
    let toolContext: String?
    let inlineDiff: String?

    init(_ m: TranscriptMessage) {
        role = m.role
        text = m.text
        reasoning = m.reasoning
        toolName = m.toolName
        toolCallId = m.toolCallId
        toolArgs = m.toolArgs
        timestamp = m.timestamp
        rowId = m.rowId
        displayKind = m.displayKind
        toolContext = m.toolContext
        inlineDiff = m.inlineDiff
    }

    func toCore() -> TranscriptMessage {
        TranscriptMessage(
            role: role,
            text: text,
            reasoning: reasoning,
            toolName: toolName,
            toolCallId: toolCallId,
            toolArgs: toolArgs,
            timestamp: timestamp,
            rowId: rowId,
            displayKind: displayKind,
            toolContext: toolContext,
            inlineDiff: inlineDiff
        )
    }
}

private struct CachedSessionSnapshot: Codable {
    let sessionId: String
    let storedSessionId: String?
    let profile: String
    let revision: Int64?
    let executionGeneration: Int64?
    let messageCount: UInt32?
    let messages: [CachedTranscriptMessage]
    let info: CachedSessionInfo

    var failure: String?

    init(_ s: SessionSnapshot, maxMessages: Int, failure: TurnFailure?) {
        self.failure = failure.map { encodeTurnFailure(card: $0) }
        sessionId = s.sessionId
        storedSessionId = s.storedSessionId
        profile = s.profile
        revision = s.revision
        executionGeneration = s.executionGeneration
        messageCount = s.messageCount
        let slice = s.messages.count > maxMessages ? Array(s.messages.suffix(maxMessages)) : s.messages
        messages = slice.map(CachedTranscriptMessage.init)
        info = CachedSessionInfo(s.info)
    }

    func toCore() -> SessionSnapshot {
        SessionSnapshot(
            sessionId: sessionId,
            storedSessionId: storedSessionId,
            profile: profile,
            running: false,
            revision: revision,
            executionGeneration: executionGeneration,
            messageCount: messageCount,
            messages: messages.map { $0.toCore() },
            pending: [],
            info: info.toCore()
        )
    }
}
