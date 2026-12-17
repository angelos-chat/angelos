import Foundation
import HermesCore

/// Shared constants and file-protection helpers for the Angelos App Group used by the iOS Share
/// Extension (`AngelosShare`) and the main app.
///
/// Privacy invariants:
/// - Destination snapshots and pending share payloads live strictly inside the App Group container
///   (`group.tech.route.angelos`), excluded from iCloud/iTunes backup, protected with
///   `completeUntilFirstUserAuthentication`, and never indexed in Spotlight or donated to Siri.
enum ShareAppGroup {
    static let identifier = "group.tech.route.angelos"
    static let snapshotFilename = "share-destinations.json"
    static let pendingDirectoryName = "pending-share"
    static let manifestFilename = "manifest.json"
    static let maxPendingAgeSeconds: TimeInterval = 24 * 60 * 60
    static let maxRecentDestinations: UInt32 = 30

    static func containerURL(fileManager: FileManager = .default) -> URL? {
        #if os(iOS) || os(macOS)
        return fileManager.containerURL(forSecurityApplicationGroupIdentifier: identifier)
        #else
        return nil
        #endif
    }

    /// Marks [url] excluded from backup and applies `completeUntilFirstUserAuthentication` on iOS.
    static func protectFile(at url: URL, fileManager: FileManager = .default) {
        var mutable = url
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? mutable.setResourceValues(values)
        #if os(iOS)
        try? fileManager.setAttributes(
            [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication],
            ofItemAtPath: url.path
        )
        #endif
    }
}

/// Minimal destination snapshot of the active gateway written by the main app into the App Group
/// container whenever the chat list refreshes, and deleted when the gateway is removed or unpaired.
struct ShareDestinationSnapshot: Codable, Equatable, Sendable {
    struct ChatRow: Codable, Equatable, Sendable, Identifiable {
        let sessionId: String
        let profile: String
        let title: String
        let botLabel: String
        let updatedAt: UInt64?
        let running: Bool
        /// Result of `chatRowMark` ("face", "calendar", "mail", or "plain"), precomputed by the
        /// main app so the Share Extension renders Home's face rule without linking HermesCore.
        let rowMark: String
        /// Optional project id & name when this chat belongs to a project (P1 Recent tag & drill-in).
        let projectId: String?
        let projectName: String?

        var id: String { sessionId }

        enum CodingKeys: String, CodingKey {
            case sessionId, profile, title, botLabel, updatedAt, running, rowMark, projectId, projectName
        }

        init(
            sessionId: String,
            profile: String,
            title: String,
            botLabel: String,
            updatedAt: UInt64?,
            running: Bool,
            rowMark: String = "plain",
            projectId: String? = nil,
            projectName: String? = nil
        ) {
            self.sessionId = sessionId
            self.profile = profile
            self.title = title
            self.botLabel = botLabel
            self.updatedAt = updatedAt
            self.running = running
            self.rowMark = rowMark
            self.projectId = projectId
            self.projectName = projectName
        }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: CodingKeys.self)
            sessionId = try container.decode(String.self, forKey: .sessionId)
            profile = try container.decode(String.self, forKey: .profile)
            title = try container.decode(String.self, forKey: .title)
            botLabel = try container.decode(String.self, forKey: .botLabel)
            updatedAt = try container.decodeIfPresent(UInt64.self, forKey: .updatedAt)
            running = try container.decode(Bool.self, forKey: .running)
            rowMark = try container.decodeIfPresent(String.self, forKey: .rowMark) ?? "plain"
            projectId = try container.decodeIfPresent(String.self, forKey: .projectId)
            projectName = try container.decodeIfPresent(String.self, forKey: .projectName)
        }
    }

    struct ProjectRow: Codable, Equatable, Sendable, Identifiable {
        let projectId: String
        let name: String
        let path: String?
        let chatCount: UInt32
        let lastActive: UInt64?
        let countLabel: String

        var id: String { projectId }
    }

    struct BotRow: Codable, Equatable, Sendable, Identifiable {
        let profile: String
        let label: String
        let isDefault: Bool
        let canonicalSessionId: String?
        let colorHex: UInt32
        let eyeHex: UInt32
        let shape: String
        let themed: Bool

        var id: String { profile }
    }

    let gatewayId: String
    let gatewayName: String
    let updatedAt: Double
    let recent: [ChatRow]
    let bots: [BotRow]
    let projects: [ProjectRow]

    enum CodingKeys: String, CodingKey {
        case gatewayId, gatewayName, updatedAt, recent, bots, projects
    }

    init(
        gatewayId: String,
        gatewayName: String,
        updatedAt: Double,
        recent: [ChatRow],
        bots: [BotRow],
        projects: [ProjectRow] = []
    ) {
        self.gatewayId = gatewayId
        self.gatewayName = gatewayName
        self.updatedAt = updatedAt
        self.recent = recent
        self.bots = bots
        self.projects = projects
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        gatewayId = try container.decode(String.self, forKey: .gatewayId)
        gatewayName = try container.decode(String.self, forKey: .gatewayName)
        updatedAt = try container.decode(Double.self, forKey: .updatedAt)
        recent = try container.decode([ChatRow].self, forKey: .recent)
        bots = try container.decode([BotRow].self, forKey: .bots)
        projects = try container.decodeIfPresent([ProjectRow].self, forKey: .projects) ?? []
    }

    /// Builds the active gateway's snapshot using the shared core's `shareDestinationsWithProjects`
    /// and `botMarkPalette` rules so iOS agrees with Android and Desktop.
    static func build(
        gatewayId: String,
        gatewayName: String,
        sessions: [SessionSummary],
        bots: [RosterBot],
        projects: [ProjectNode] = [],
        now: Date = Date()
    ) -> ShareDestinationSnapshot {
        let list = shareDestinationsWithProjects(
            sessions: sessions,
            bots: bots,
            projects: projects,
            query: "",
            maxRecent: ShareAppGroup.maxRecentDestinations,
            maxProjects: 3
        )
        let allProjectRows = shareAllProjects(projects: projects, query: "").map { p in
            ProjectRow(
                projectId: p.projectId,
                name: p.name,
                path: p.path,
                chatCount: p.chatCount,
                lastActive: p.lastActive,
                countLabel: p.countLabel
            )
        }
        let botByProfile = Dictionary(
            bots.map { ($0.profile.name.lowercased(), $0) },
            uniquingKeysWith: { first, _ in first }
        )
        let sessionById = Dictionary(
            sessions.map { ($0.sessionId, $0) },
            uniquingKeysWith: { first, _ in first }
        )
        let chatRows = list.recent.map { row in
            let source = sessionById[row.sessionId]?.source
            let mark = chatRowMark(
                profile: row.profile,
                source: source,
                status: BotRowStatus(working: row.running),
                inProfileFold: false
            )
            let rowMark: String
            switch mark {
            case .face: rowMark = "face"
            case .calendar: rowMark = "calendar"
            case .mail: rowMark = "mail"
            case .plain: rowMark = "plain"
            }
            return ChatRow(
                sessionId: row.sessionId,
                profile: row.profile,
                title: row.title,
                botLabel: row.botLabel,
                updatedAt: row.updatedAt,
                running: row.running,
                rowMark: rowMark,
                projectId: row.projectId,
                projectName: row.projectName
            )
        }
        let botRows = list.bots.map { botDest -> BotRow in
            if let rosterBot = botByProfile[botDest.profile.lowercased()] {
                let appearance = botAppearance(bot: rosterBot)
                let palette = botMarkPalette(appearance: appearance, stockDefault: isStockDefaultBot(bot: rosterBot))
                return BotRow(
                    profile: botDest.profile,
                    label: botDest.label,
                    isDefault: botDest.isDefault,
                    canonicalSessionId: botDest.canonicalSessionId,
                    colorHex: palette.body,
                    eyeHex: palette.eye,
                    shape: palette.shape,
                    themed: palette.themed
                )
            }
            return BotRow(
                profile: botDest.profile,
                label: botDest.label,
                isDefault: botDest.isDefault,
                canonicalSessionId: botDest.canonicalSessionId,
                colorHex: 0x1F2937,
                eyeHex: 0xFFFFFF,
                shape: "pebble",
                themed: botDest.isDefault
            )
        }
        return ShareDestinationSnapshot(
            gatewayId: gatewayId,
            gatewayName: gatewayName,
            updatedAt: now.timeIntervalSince1970,
            recent: chatRows,
            bots: botRows,
            projects: allProjectRows
        )
    }
}

/// Reads, writes, and deletes `share-destinations.json` inside an App Group directory (injectable
/// for Linux and XCTest verification).
struct ShareSnapshotStore: Sendable {
    let baseDirectory: URL?

    init(baseDirectory: URL? = ShareAppGroup.containerURL()) {
        self.baseDirectory = baseDirectory
    }

    private var snapshotURL: URL? {
        baseDirectory?.appendingPathComponent(ShareAppGroup.snapshotFilename)
    }

    func write(_ snapshot: ShareDestinationSnapshot, fileManager: FileManager = .default) throws {
        guard let dir = baseDirectory, let url = snapshotURL else { return }
        try fileManager.createDirectory(at: dir, withIntermediateDirectories: true)
        let data = try JSONEncoder().encode(snapshot)
        try data.write(to: url, options: [.atomic])
        ShareAppGroup.protectFile(at: url, fileManager: fileManager)
    }

    func read() -> ShareDestinationSnapshot? {
        guard let url = snapshotURL, let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(ShareDestinationSnapshot.self, from: data)
    }

    func delete(fileManager: FileManager = .default) {
        guard let url = snapshotURL else { return }
        try? fileManager.removeItem(at: url)
    }
}

/// Manifest written by the Share Extension into `pending-share/<uuid>/manifest.json` and consumed
/// by the main app when it foregrounds or receives `angelos://share/<uuid>`.
struct PendingShareManifest: Codable, Equatable, Sendable {
    enum Destination: Codable, Equatable, Sendable {
        case existingChat(gatewayId: String, sessionId: String, profile: String, title: String, projectName: String? = nil)
        case botChat(gatewayId: String, profile: String, canonicalSessionId: String?, label: String)
        case newChat(gatewayId: String, profile: String?)
        case newDraft(gatewayId: String, profile: String?, projectId: String?, projectName: String?, projectPath: String?)

        var gatewayId: String {
            switch self {
            case .existingChat(let gatewayId, _, _, _, _): return gatewayId
            case .botChat(let gatewayId, _, _, _): return gatewayId
            case .newChat(let gatewayId, _): return gatewayId
            case .newDraft(let gatewayId, _, _, _, _): return gatewayId
            }
        }
    }

    struct StagedItem: Codable, Equatable, Sendable {
        let id: String
        let filename: String
        let mimeType: String
        let relativePath: String
        let sizeBytes: UInt64
    }

    let id: String
    let createdAt: Double
    let destination: Destination
    let items: [StagedItem]
    let composerText: String
}

/// Result of consuming a pending share folder from the App Group container.
struct ConsumedPendingShare: Equatable, Sendable {
    let manifest: PendingShareManifest
    let attachments: [ComposerAttachment]
    let failures: [String]
}

/// Manages `pending-share/<uuid>/` handoff folders inside the App Group container.
struct PendingShareStore: Sendable {
    let baseDirectory: URL?

    init(baseDirectory: URL? = ShareAppGroup.containerURL()) {
        self.baseDirectory = baseDirectory
    }

    private var pendingRoot: URL? {
        baseDirectory?.appendingPathComponent(ShareAppGroup.pendingDirectoryName, isDirectory: true)
    }

    /// Parses `angelos://share/<uuid>` and returns `<uuid>`, rejecting empty or traversal paths.
    static func parseHandoffURL(_ url: URL) -> String? {
        guard url.scheme?.lowercased() == "angelos",
              url.host?.lowercased() == "share"
        else { return nil }
        let raw = url.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        guard !raw.isEmpty,
              !raw.contains("/"),
              !raw.contains(".."),
              raw.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-" || $0 == "_") })
        else { return nil }
        return raw
    }

    /// Writes [manifest] and protects its folder inside `pending-share/<id>/`.
    func write(manifest: PendingShareManifest, fileManager: FileManager = .default) throws -> URL? {
        guard let root = pendingRoot else { return nil }
        let folder = root.appendingPathComponent(manifest.id, isDirectory: true)
        try fileManager.createDirectory(at: folder, withIntermediateDirectories: true)
        ShareAppGroup.protectFile(at: folder, fileManager: fileManager)
        let manifestURL = folder.appendingPathComponent(ShareAppGroup.manifestFilename)
        let data = try JSONEncoder().encode(manifest)
        try data.write(to: manifestURL, options: [.atomic])
        ShareAppGroup.protectFile(at: manifestURL, fileManager: fileManager)
        return folder
    }

    /// Deletes any pending-share folders belonging to [gatewayId] (e.g. on gateway removal).
    func purge(gatewayId: String, fileManager: FileManager = .default) {
        guard let root = pendingRoot,
              let entries = try? fileManager.contentsOfDirectory(
                  at: root,
                  includingPropertiesForKeys: nil,
                  options: [.skipsHiddenFiles]
              )
        else { return }
        for folder in entries {
            let manifestURL = folder.appendingPathComponent(ShareAppGroup.manifestFilename)
            if let data = try? Data(contentsOf: manifestURL),
               let manifest = try? JSONDecoder().decode(PendingShareManifest.self, from: data),
               manifest.destination.gatewayId == gatewayId {
                try? fileManager.removeItem(at: folder)
            }
        }
    }

    /// Deletes all pending-share folders in the App Group container.
    func purgeAll(fileManager: FileManager = .default) {
        guard let root = pendingRoot else { return }
        try? fileManager.removeItem(at: root)
    }

    /// Deletes any pending-share folders older than 24 hours.
    func sweepExpired(now: Date = Date(), fileManager: FileManager = .default) {
        guard let root = pendingRoot,
              let entries = try? fileManager.contentsOfDirectory(
                  at: root,
                  includingPropertiesForKeys: [.contentModificationDateKey],
                  options: [.skipsHiddenFiles]
              )
        else { return }
        let cutoff = now.timeIntervalSince1970 - ShareAppGroup.maxPendingAgeSeconds
        for folder in entries {
            let manifestURL = folder.appendingPathComponent(ShareAppGroup.manifestFilename)
            if let data = try? Data(contentsOf: manifestURL),
               let manifest = try? JSONDecoder().decode(PendingShareManifest.self, from: data) {
                if manifest.createdAt < cutoff {
                    try? fileManager.removeItem(at: folder)
                }
            } else if let mod = (try? folder.resourceValues(forKeys: [.contentModificationDateKey]))?.contentModificationDate,
                      mod.timeIntervalSince1970 < cutoff {
                try? fileManager.removeItem(at: folder)
            }
        }
    }

    /// Consumes the pending share matching [id] (or the newest unexpired one if [id] is nil),
    /// reads its staged files into [ComposerAttachment]s, and deletes the pending folder.
    func consume(
        id: String? = nil,
        now: Date = Date(),
        fileManager: FileManager = .default,
        remainingCapacity: (PendingShareManifest) -> Int? = { _ in ComposerAttachment.maxTotalBytes }
    ) -> ConsumedPendingShare? {
        sweepExpired(now: now, fileManager: fileManager)
        guard let root = pendingRoot else { return nil }
        let folder: URL
        if let id {
            guard !id.isEmpty, !id.contains("/"), !id.contains("..") else { return nil }
            let candidate = root.appendingPathComponent(id, isDirectory: true)
            guard fileManager.fileExists(atPath: candidate.path) else { return nil }
            folder = candidate
        } else {
            guard let entries = try? fileManager.contentsOfDirectory(
                at: root,
                includingPropertiesForKeys: nil,
                options: [.skipsHiddenFiles]
            ) else { return nil }
            let decoded: [(URL, PendingShareManifest)] = entries.compactMap { dir in
                let url = dir.appendingPathComponent(ShareAppGroup.manifestFilename)
                guard let data = try? Data(contentsOf: url),
                      let manifest = try? JSONDecoder().decode(PendingShareManifest.self, from: data)
                else { return nil }
                return (dir, manifest)
            }
            guard let newest = decoded.max(by: { $0.1.createdAt < $1.1.createdAt }) else {
                return nil
            }
            folder = newest.0
        }

        let manifestURL = folder.appendingPathComponent(ShareAppGroup.manifestFilename)
        // A protected manifest can be temporarily unavailable during launch.
        guard let data = try? Data(contentsOf: manifestURL),
              let manifest = try? JSONDecoder().decode(PendingShareManifest.self, from: data)
        else { return nil }

        let cutoff = now.timeIntervalSince1970 - ShareAppGroup.maxPendingAgeSeconds
        if manifest.createdAt < cutoff {
            try? fileManager.removeItem(at: folder)
            return nil
        }

        // A nil budget means the model hasn't resolved a destination yet. Leave the share intact.
        guard var remaining = remainingCapacity(manifest) else { return nil }
        var attachments: [ComposerAttachment] = []
        var failures: [String] = []
        for item in manifest.items {
            let label = (item.filename as NSString).lastPathComponent
            let fileURL = folder.appendingPathComponent(item.relativePath)
            guard !item.relativePath.split(separator: "/").contains(".."), !item.relativePath.hasPrefix("/"),
                  let values = try? fileURL.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey]),
                  values.isRegularFile == true, let size = values.fileSize else {
                failures.append("\(label) couldn't be read.")
                continue
            }
            guard size <= ComposerAttachment.maxBytes, size <= remaining else {
                failures.append("\(label) exceeds the attachment size limit.")
                continue
            }
            guard let bytes = try? Data(contentsOf: fileURL), bytes.count == size else {
                failures.append("\(label) couldn't be read.")
                continue
            }
            remaining -= size
            attachments.append(ComposerAttachment(filename: item.filename, data: bytes, mime: item.mimeType))
        }

        // Always delete the pending folder once consumed so nothing lingers in the App Group.
        try? fileManager.removeItem(at: folder)
        return ConsumedPendingShare(manifest: manifest, attachments: attachments, failures: failures)
    }
}
