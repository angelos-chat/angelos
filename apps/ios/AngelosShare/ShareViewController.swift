import Foundation
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// Share Extension entry point (`com.apple.share-services`).
///
/// Privacy invariants:
/// - Runs strictly in the extension's own sandbox and reads only the active gateway's cached
///   destination snapshot (`share-destinations.json`) from the shared App Group container
///   (`group.tech.route.angelos`).
/// - No `INSendMessageIntent`, no `INInteraction` donations, no CoreSpotlight indexing, no network
///   requests, and no Keychain secrets.
/// - Streams shared files via `NSItemProvider.loadFileRepresentation` into `pending-share/<uuid>/`
///   without decoding large images in memory, enforcing the 25 MiB limit before copying.
/// - Never sends; hands off to Angelos via `manifest.json` + `angelos://share/<uuid>` and shows
///   the `ios-handoff` confirmation screen.
final class ShareViewController: UIViewController {
    private var hostingController: UIHostingController<ShareExtensionRootView>?
    private let loader = ShareExtensionModel()

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground

        let rootView = ShareExtensionRootView(
            model: loader,
            onCancel: { [weak self] in
                self?.loader.cleanupStaging()
                self?.extensionContext?.cancelRequest(
                    withError: NSError(domain: "tech.route.angelos.share", code: 0)
                )
            },
            onOpenApp: { [weak self] url in
                self?.openHostApp(url: url)
            },
            onDone: { [weak self] in
                self?.extensionContext?.completeRequest(returningItems: nil)
            }
        )

        let host = UIHostingController(rootView: rootView)
        addChild(host)
        host.view.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(host.view)
        NSLayoutConstraint.activate([
            host.view.topAnchor.constraint(equalTo: view.topAnchor),
            host.view.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            host.view.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            host.view.trailingAnchor.constraint(equalTo: view.trailingAnchor),
        ])
        host.didMove(toParent: self)
        hostingController = host

        let items = (extensionContext?.inputItems as? [NSExtensionItem]) ?? []
        Task { await loader.load(extensionItems: items) }
    }

    /// `extensionContext.open` works only for Today widgets, so a share extension asks the
    /// `UIApplication` at the end of its responder chain. iOS does not promise that this works:
    /// when it does not, the sheet stays and says to open Angelos by hand (the share waits in the
    /// App Group either way).
    private func openHostApp(url: URL) {
        var responder: UIResponder? = self
        while let current = responder, !(current is UIApplication) { responder = current.next }
        guard let application = responder as? UIApplication else {
            loader.openAppFailed = true
            return
        }
        application.open(url, options: [:]) { [weak self] opened in
            if opened {
                self?.extensionContext?.completeRequest(returningItems: nil)
            } else {
                self?.loader.openAppFailed = true
            }
        }
    }
}

// MARK: - App Group Mirror Types (matches Angelos/Model/ShareExtensionBridge.swift)

private enum ExtensionAppGroup {
    static let identifier = "group.tech.route.angelos"
    static let snapshotFilename = "share-destinations.json"
    static let pendingDirectoryName = "pending-share"
    static let manifestFilename = "manifest.json"

    static var containerURL: URL? {
        FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: identifier)
    }

    static func protectFile(at url: URL) {
        var mutable = url
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? mutable.setResourceValues(values)
        try? FileManager.default.setAttributes(
            [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication],
            ofItemAtPath: url.path
        )
    }
}

private struct ExtensionSnapshot: Codable {
    struct ChatRow: Codable, Identifiable {
        let sessionId: String
        let profile: String
        let title: String
        let botLabel: String
        let updatedAt: UInt64?
        let running: Bool
        let rowMark: String
        let projectId: String?
        let projectName: String?
        var id: String { sessionId }

        enum CodingKeys: String, CodingKey {
            case sessionId, profile, title, botLabel, updatedAt, running, rowMark, projectId, projectName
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

    struct ProjectRow: Codable, Identifiable, Equatable {
        let projectId: String
        let name: String
        let path: String?
        let chatCount: UInt32
        let lastActive: UInt64?
        let countLabel: String
        var id: String { projectId }
    }

    struct BotRow: Codable, Identifiable {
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

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        gatewayId = try container.decode(String.self, forKey: .gatewayId)
        gatewayName = try container.decode(String.self, forKey: .gatewayName)
        updatedAt = try container.decode(Double.self, forKey: .updatedAt)
        recent = try container.decode([ChatRow].self, forKey: .recent)
        bots = try container.decode([BotRow].self, forKey: .bots)
        projects = try container.decodeIfPresent([ProjectRow].self, forKey: .projects) ?? []
    }
}

private struct ExtensionPendingManifest: Codable {
    enum Destination: Codable {
        case existingChat(gatewayId: String, sessionId: String, profile: String, title: String, projectName: String? = nil)
        case botChat(gatewayId: String, profile: String, canonicalSessionId: String?, label: String)
        case newChat(gatewayId: String, profile: String?)
        case newDraft(gatewayId: String, profile: String?, projectId: String?, projectName: String?, projectPath: String?)
    }

    struct StagedItem: Codable {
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

private struct PreparedShareRow: Identifiable, Sendable {
    let id: String
    let kind: StagedShareKind
    let displayName: String
    let subtitle: String
    let mimeType: String
    let sizeBytes: UInt64?
    let tempFileURL: URL?
    let failureReason: String?

    static func failure(_ id: String, _ name: String?, _ reason: String) -> Self {
        let label = ((name ?? "") as NSString).lastPathComponent
        return Self(id: id, kind: .otherFile, displayName: label.isEmpty ? "Attachment" : label,
                    subtitle: reason, mimeType: "", sizeBytes: nil, tempFileURL: nil, failureReason: reason)
    }
}

@MainActor
private final class ShareExtensionModel: ObservableObject {
    @Published var snapshot: ExtensionSnapshot?
    @Published var rows: [PreparedShareRow] = []
    @Published var composerText: String = ""
    @Published var searchQuery: String = ""
    @Published var isLoading: Bool = true
    @Published var handoffDestinationName: String?
    @Published var handoffURL: URL?
    /// iOS did not open Angelos from the sheet: its button gives way to a note.
    @Published var openAppFailed = false

    private var stagingTempDir: URL?

    var acceptedFiles: [PreparedShareRow] {
        rows.filter { $0.failureReason == nil && $0.tempFileURL != nil }
    }

    var rejectedRows: [PreparedShareRow] {
        rows.filter { $0.failureReason != nil }
    }

    var hasSendableContent: Bool {
        !acceptedFiles.isEmpty || !composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    @Published var commitFailed = false

    var errorBanner: String? {
        guard let first = rejectedRows.first else { return nil }
        if rejectedRows.count == 1 { return first.failureReason }
        return "\(rejectedRows.count) of \(rows.count) items couldn't be added."
    }

    func filteredChats() -> [ExtensionSnapshot.ChatRow] {
        guard let snapshot else { return [] }
        let q = foldSearch(searchQuery)
        if q.isEmpty { return snapshot.recent }
        return snapshot.recent.filter {
            foldSearch($0.title).contains(q)
                || foldSearch($0.botLabel).contains(q)
                || foldSearch($0.profile).contains(q)
                || foldSearch($0.projectName ?? "").contains(q)
        }
    }

    func filteredProjects() -> [ExtensionSnapshot.ProjectRow] {
        guard let snapshot else { return [] }
        let q = foldSearch(searchQuery)
        if q.isEmpty {
            return Array(snapshot.projects.prefix(3))
        }
        return snapshot.projects.filter { foldSearch($0.name).contains(q) }
    }

    func hasMoreProjects() -> Bool {
        guard let snapshot else { return false }
        return foldSearch(searchQuery).isEmpty && snapshot.projects.count > 3
    }

    func chats(in project: ExtensionSnapshot.ProjectRow, query: String) -> [ExtensionSnapshot.ChatRow] {
        guard let snapshot else { return [] }
        let q = foldSearch(query)
        return snapshot.recent.filter { chat in
            guard chat.projectId == project.projectId else { return false }
            if q.isEmpty { return true }
            return foldSearch(chat.title).contains(q)
                || foldSearch(chat.botLabel).contains(q)
                || foldSearch(chat.profile).contains(q)
        }
    }

    func filteredBots() -> [ExtensionSnapshot.BotRow] {
        guard let snapshot else { return [] }
        let q = foldSearch(searchQuery)
        if q.isEmpty { return snapshot.bots }
        return snapshot.bots.filter {
            foldSearch($0.label).contains(q) || foldSearch($0.profile).contains(q)
        }
    }

    func load(extensionItems: [NSExtensionItem]) async {
        defer { isLoading = false }
        if let url = ExtensionAppGroup.containerURL?.appendingPathComponent(ExtensionAppGroup.snapshotFilename),
           let data = try? Data(contentsOf: url),
           let decoded = try? JSONDecoder().decode(ExtensionSnapshot.self, from: data) {
            snapshot = decoded
        }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("angelos-share-\(UUID().uuidString)", isDirectory: true)
        try? FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        stagingTempDir = tempDir

        var collectedRows: [PreparedShareRow] = []
        var textParts: [String] = []
        var seenURLs: Set<String> = []
        var remaining = 50 * 1024 * 1024
        var index = 0

        for item in extensionItems {
            let itemTitle = item.attributedTitle?.string.trimmingCharacters(in: .whitespacesAndNewlines)
            let providers = item.attachments ?? []
            for provider in providers {
                let rowId = "item-\(index)"
                index += 1

                var attempted: [ShareLoadAction] = []
                attempts: while true {
                    let action = selectShareLoadAction(
                        registeredTypeIdentifiers: provider.registeredTypeIdentifiers, attempted: attempted
                    ) { id, parent in
                        guard let type = UTType(id), let base = UTType(parent) else { return false }
                        return type.conforms(to: base)
                    }
                    attempted.append(action)
                    let text: String
                    switch action {
                    case .fileRepresentation, .fileURLItem, .webURL:
                        guard let result = await loadRepresentation(provider, action, rowId, tempDir, remaining)
                        else { continue }
                        switch result {
                        case .file(let row):
                            collectedRows.append(row)
                            remaining -= Int(row.sizeBytes ?? 0)
                            break attempts
                        case .link(let link): text = link
                        }
                    case .plainText(let type):
                        guard let string = await loadText(provider: provider, type: type) else { continue }
                        text = string.trimmingCharacters(in: .whitespacesAndNewlines)
                        if text.isEmpty { continue }
                    case .error(let reason):
                        collectedRows.append(.failure(rowId, provider.suggestedName, reason))
                        break attempts
                    }
                    if seenURLs.contains(text) || textParts.contains(text) { break }
                    if let url = shareWebLink(text) {
                        seenURLs.insert(text)
                        let host = url.host?.replacingOccurrences(of: "^www\\.", with: "", options: .regularExpression)
                        let title = itemTitle?.isEmpty == false && itemTitle != text ? itemTitle : nil
                        textParts.append(title.map { "\($0)\n\(text)" } ?? text)
                        collectedRows.append(PreparedShareRow(
                            id: rowId, kind: .link, displayName: title ?? host ?? text,
                            subtitle: host.map { "\($0) · Link" } ?? "Link",
                            mimeType: "text/uri-list", sizeBytes: nil, tempFileURL: nil, failureReason: nil
                        ))
                    } else {
                        textParts.append(text)
                        collectedRows.append(PreparedShareRow(
                            id: rowId, kind: .text, displayName: String(text.prefix(80)), subtitle: "Text",
                            mimeType: "text/plain", sizeBytes: nil, tempFileURL: nil, failureReason: nil
                        ))
                    }
                    break
                }
            }
        }

        if collectedRows.isEmpty { collectedRows.append(.failure("empty", nil, "Couldn't read shared item")) }
        rows = collectedRows
        composerText = textParts.joined(separator: "\n\n")
    }

    func commit(destination: ExtensionPendingManifest.Destination, displayTitle: String) {
        commitFailed = false
        guard let container = ExtensionAppGroup.containerURL else { commitFailed = true; return }
        let shareId = UUID().uuidString
        let pendingDir = container
            .appendingPathComponent(ExtensionAppGroup.pendingDirectoryName, isDirectory: true)
            .appendingPathComponent(shareId, isDirectory: true)
        let filesDir = pendingDir.appendingPathComponent("files", isDirectory: true)
        let fm = FileManager.default
        do {
            try fm.createDirectory(at: filesDir, withIntermediateDirectories: true)
            ExtensionAppGroup.protectFile(at: pendingDir)
            var staged: [ExtensionPendingManifest.StagedItem] = []
            for (idx, row) in acceptedFiles.enumerated() {
                guard let src = row.tempFileURL else { continue }
                let safeName = "\(idx)-\(row.displayName.replacingOccurrences(of: "/", with: "_"))"
                let dst = filesDir.appendingPathComponent(safeName)
                try fm.copyItem(at: src, to: dst)
                ExtensionAppGroup.protectFile(at: dst)
                staged.append(ExtensionPendingManifest.StagedItem(
                    id: row.id,
                    filename: row.displayName,
                    mimeType: row.mimeType,
                    relativePath: "files/\(safeName)",
                    sizeBytes: row.sizeBytes ?? 0
                ))
            }
            let manifest = ExtensionPendingManifest(
                id: shareId,
                createdAt: Date().timeIntervalSince1970,
                destination: destination,
                items: staged,
                composerText: composerText
            )
            let manifestURL = pendingDir.appendingPathComponent(ExtensionAppGroup.manifestFilename)
            try JSONEncoder().encode(manifest).write(to: manifestURL, options: [.atomic])
            ExtensionAppGroup.protectFile(at: manifestURL)
            cleanupStaging()
            handoffDestinationName = displayTitle
            handoffURL = URL(string: "angelos://share/\(shareId)")
        } catch {
            commitFailed = true
            try? fm.removeItem(at: pendingDir)
        }
    }

    func cleanupStaging() {
        if let dir = stagingTempDir {
            try? FileManager.default.removeItem(at: dir)
            stagingTempDir = nil
        }
    }

    private func foldSearch(_ input: String) -> String {
        input
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .folding(options: [.diacriticInsensitive, .caseInsensitive], locale: nil)
    }

    private enum Representation: Sendable {
        case file(PreparedShareRow)
        case link(String)
    }

    /// The provider's temporary URL is valid only during the callback.
    private func loadRepresentation(
        _ provider: NSItemProvider, _ action: ShareLoadAction, _ id: String, _ tempDir: URL, _ remaining: Int
    ) async -> Representation? {
        let name = provider.suggestedName
        return await withCheckedContinuation { continuation in
            if case .fileRepresentation(let type, let kind) = action {
                provider.loadFileRepresentation(forTypeIdentifier: type) { url, _ in
                    let row = url.flatMap { Self.stage($0, name, type, kind, id, tempDir, remaining) }
                    continuation.resume(returning: row.map(Representation.file))
                }
                return
            }
            let type = action == .fileURLItem ? UTType.fileURL : UTType.url
            provider.loadItem(forTypeIdentifier: type.identifier, options: nil) { item, _ in
                let string = (item as? String) ?? (item as? Data).flatMap { String(data: $0, encoding: .utf8) }
                guard let url = (item as? URL) ?? string.flatMap({ URL(string: $0) }) else {
                    continuation.resume(returning: nil)
                    return
                }
                if url.isFileURL {
                    let scoped = url.startAccessingSecurityScopedResource()
                    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                    let row = Self.stage(url, name, "", .otherFile, id, tempDir, remaining)
                    if row == nil && action == .webURL {
                        continuation.resume(returning: .file(.failure(id, name, "Couldn't read file")))
                    } else {
                        continuation.resume(returning: row.map(Representation.file))
                    }
                } else if action == .webURL, shareWebLink(url.absoluteString) != nil {
                    continuation.resume(returning: .link(url.absoluteString))
                } else {
                    continuation.resume(returning: nil)
                }
            }
        }
    }

    nonisolated private static func stage(
        _ url: URL, _ name: String?, _ type: String, _ fallback: StagedShareKind,
        _ id: String, _ tempDir: URL, _ remaining: Int
    ) -> PreparedShareRow? {
        guard url.isFileURL, let values = try? url.resourceValues(forKeys: [.fileSizeKey, .isDirectoryKey, .isRegularFileKey])
        else { return nil }
        let ut = type.isEmpty ? nil : UTType(type)
        let info = ShareFileInfo(suggestedName: name, source: url, typeId: type, fallback: fallback,
                                 preferredExtension: ut?.preferredFilenameExtension,
                                 preferredMIME: type == "public.data" ? nil : ut?.preferredMIMEType,
                                 mimeForExtension: { UTType(filenameExtension: $0)?.preferredMIMEType })
        if let reason = shareFileFailure(isDirectory: values.isDirectory == true, size: values.fileSize, remaining: remaining) {
            return .failure(id, info.name, reason)
        }
        guard values.isRegularFile == true, let size = values.fileSize, size >= 0 else { return nil }
        let dst = tempDir.appendingPathComponent(id)
        do {
            try FileManager.default.copyItem(at: url, to: dst)
        } catch {
            try? FileManager.default.removeItem(at: dst)
            return nil
        }
        let sizeLabel = ByteCountFormatter.string(fromByteCount: Int64(size), countStyle: .file)
        let label: String
        switch info.kind {
        case .image: label = "Photo"
        case .pdf: label = "PDF"
        case .document: label = "Document"
        default: label = "File"
        }
        return PreparedShareRow(id: id, kind: info.kind, displayName: info.name, subtitle: "\(label) · \(sizeLabel)",
                                mimeType: info.mime, sizeBytes: UInt64(size), tempFileURL: dst, failureReason: nil)
    }

    private func loadText(provider: NSItemProvider, type: String) async -> String? {
        await withCheckedContinuation { continuation in
            provider.loadItem(forTypeIdentifier: type, options: nil) { item, _ in
                let data = item as? Data
                continuation.resume(returning: (item as? String) ?? data.flatMap {
                    String(data: $0, encoding: type.contains("utf16") ? .utf16 : .utf8)
                })
            }
        }
    }

}

// MARK: - SwiftUI Variant A Picker + iOS Handoff View

private struct ShareExtensionRootView: View {
    @ObservedObject var model: ShareExtensionModel
    let onCancel: () -> Void
    let onOpenApp: (URL) -> Void
    let onDone: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            headerBar
            Divider()
            if model.commitFailed {
                Text("Couldn't save the share. Try again.").foregroundStyle(.red)
            }
            if let destinationName = model.handoffDestinationName {
                handoffView(destinationName: destinationName)
            } else if model.isLoading {
                Spacer()
                ProgressView()
                Spacer()
            } else if let snapshot = model.snapshot {
                pickerBody(snapshot: snapshot)
            } else {
                emptyGatewayView
            }
        }
        .background(Color(.systemGroupedBackground))
    }

    private var headerBar: some View {
        HStack {
            Button("Cancel", action: onCancel)
                .font(.body)
            Spacer()
            VStack(spacing: 1) {
                Text("Add to Angelos")
                    .font(.headline)
                if let name = model.snapshot?.gatewayName {
                    Text(name)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            Spacer()
            Text("Cancel")
                .font(.body)
                .hidden()
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .background(Color(.secondarySystemGroupedBackground))
    }

    private func handoffView(destinationName: String) -> some View {
        VStack(spacing: 14) {
            Spacer()
            Image(systemName: "checkmark.circle.fill")
                .font(.system(size: 48))
                .foregroundStyle(.green)
            Text("Added to “\(destinationName)”")
                .font(.title3.weight(.semibold))
                .multilineTextAlignment(.center)
            Text("Open Angelos to review it in the message box. Nothing has been sent.")
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 24)
            if model.openAppFailed {
                openByHandNote
            } else if let url = model.handoffURL {
                Button("Open Angelos") {
                    onOpenApp(url)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .padding(.top, 8)
            }
            Button("Done", action: onDone)
                .buttonStyle(.borderless)
            Spacer()
        }
        .padding(24)
    }

    /// Shown in place of the button when iOS did not open the app.
    private var openByHandNote: some View {
        Text("iOS did not open Angelos from here. Open it from the Home Screen.")
            .font(.subheadline)
            .multilineTextAlignment(.center)
            .padding(.horizontal, 24)
            .padding(.top, 8)
    }

    private var emptyGatewayView: some View {
        VStack(spacing: 12) {
            Spacer()
            Image(systemName: "powerplug")
                .font(.system(size: 36))
                .foregroundStyle(.secondary)
            Text("No gateway connected")
                .font(.headline)
            Text("Angelos is not paired with a gateway yet, so there is no chat to add this to. The file stays on this device.")
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 24)
            if model.openAppFailed {
                openByHandNote
            } else if let url = URL(string: "angelos://pair") {
                Button("Open Angelos to pair") {
                    model.cleanupStaging()
                    onOpenApp(url)
                }
                .buttonStyle(.borderedProminent)
                .padding(.top, 6)
            }
            Spacer()
        }
        .padding(24)
    }

    @State private var selectedProject: ExtensionSnapshot.ProjectRow?
    @State private var showingAllProjects = false
    @State private var projectSearchQuery = ""

    @ViewBuilder
    private func pickerBody(snapshot: ExtensionSnapshot) -> some View {
        if let project = selectedProject {
            projectPageBody(snapshot: snapshot, project: project)
        } else if showingAllProjects {
            allProjectsPageBody(snapshot: snapshot)
        } else {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                previewCard
                if let banner = model.errorBanner {
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .foregroundStyle(.red)
                        Text(banner)
                            .font(.footnote)
                            .foregroundStyle(.red)
                    }
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color.red.opacity(0.12), in: RoundedRectangle(cornerRadius: 12))
                    .padding(.horizontal, 16)
                }

                if model.hasSendableContent {
                    HStack(spacing: 8) {
                        Image(systemName: "magnifyingglass")
                            .foregroundStyle(.secondary)
                        TextField("Search chats and bots", text: $model.searchQuery)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                        if !model.searchQuery.isEmpty {
                            Button { model.searchQuery = "" } label: {
                                Image(systemName: "xmark.circle.fill")
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 9)
                    .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 12))
                    .padding(.horizontal, 16)

                    if model.searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        newChatRow(snapshot: snapshot)
                    }

                    let chats = model.filteredChats()
                    if !chats.isEmpty {
                        Text(model.searchQuery.isEmpty ? "Recent" : "Chats")
                            .font(.footnote.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 20)
                        VStack(spacing: 0) {
                            ForEach(chats) { chat in
                                Button {
                                    model.commit(
                                        destination: .existingChat(
                                            gatewayId: snapshot.gatewayId,
                                            sessionId: chat.sessionId,
                                            profile: chat.profile,
                                            title: chat.title,
                                            projectName: chat.projectName
                                        ),
                                        displayTitle: chat.title
                                    )
                                } label: {
                                    VStack(alignment: .leading, spacing: 2) {
                                        HStack(spacing: 6) {
                                            switch chat.rowMark {
                                            case "face":
                                                inlineBotDot(for: chat.profile, in: snapshot)
                                            case "calendar":
                                                Image(systemName: "calendar")
                                                    .font(.caption)
                                                    .foregroundStyle(.secondary)
                                                    .frame(width: 16, height: 16)
                                            case "mail":
                                                Image(systemName: "envelope")
                                                    .font(.caption)
                                                    .foregroundStyle(.secondary)
                                                    .frame(width: 16, height: 16)
                                            default:
                                                EmptyView()
                                            }
                                            Text(chat.title)
                                                .font(.body.weight(.medium))
                                                .foregroundStyle(.primary)
                                                .lineLimit(1)
                                            Spacer(minLength: 0)
                                        }
                                        HStack(spacing: 6) {
                                            if let projectName = chat.projectName, !projectName.isEmpty {
                                                HStack(spacing: 3) {
                                                    Image(systemName: "folder")
                                                        .font(.caption2)
                                                    Text(projectName)
                                                        .font(.caption2)
                                                        .lineLimit(1)
                                                }
                                                .foregroundStyle(.secondary)
                                                .padding(.horizontal, 5)
                                                .padding(.vertical, 1)
                                                .background(Color(.tertiarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 5))
                                            }
                                            Text(chatSubtitle(chat))
                                                .font(.caption)
                                                .foregroundStyle(.secondary)
                                                .lineLimit(1)
                                        }
                                    }
                                    .padding(.horizontal, 16)
                                    .padding(.vertical, 10)
                                }
                                Divider().padding(.leading, 16)
                            }
                        }
                        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14))
                        .padding(.horizontal, 16)
                    }

                    let projects = model.filteredProjects()
                    if !projects.isEmpty {
                        Text("Projects")
                            .font(.footnote.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 20)
                        VStack(spacing: 0) {
                            ForEach(projects) { project in
                                projectRowButton(project: project)
                                Divider().padding(.leading, 16)
                            }
                            if model.hasMoreProjects() {
                                Button {
                                    showingAllProjects = true
                                } label: {
                                    HStack(spacing: 10) {
                                        Image(systemName: "folder")
                                            .foregroundStyle(.secondary)
                                        Text("All projects")
                                            .font(.body.weight(.medium))
                                            .foregroundStyle(.primary)
                                        Spacer()
                                        Text("\(snapshot.projects.count)")
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                        Image(systemName: "chevron.right")
                                            .font(.caption.weight(.semibold))
                                            .foregroundStyle(.tertiary)
                                    }
                                    .padding(.horizontal, 16)
                                    .padding(.vertical, 11)
                                }
                            }
                        }
                        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14))
                        .padding(.horizontal, 16)
                    }

                    let bots = model.filteredBots()
                    if !bots.isEmpty {
                        Text("Bots")
                            .font(.footnote.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 20)
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 12) {
                                ForEach(bots) { bot in
                                    Button {
                                        model.commit(
                                            destination: .botChat(
                                                gatewayId: snapshot.gatewayId,
                                                profile: bot.profile,
                                                canonicalSessionId: bot.canonicalSessionId,
                                                label: bot.label
                                            ),
                                            displayTitle: bot.label
                                        )
                                    } label: {
                                        VStack(spacing: 6) {
                                            Circle()
                                                .fill(bot.themed ? Color.primary : colorFromHex(bot.colorHex))
                                                .frame(width: 44, height: 44)
                                                .overlay(
                                                    Text(String(bot.label.prefix(1)).uppercased())
                                                        .font(.headline)
                                                        .foregroundStyle(bot.themed ? Color(.systemBackground) : colorFromHex(bot.eyeHex))
                                                )
                                            Text(bot.label)
                                                .font(.caption)
                                                .foregroundStyle(.secondary)
                                                .lineLimit(1)
                                        }
                                        .frame(width: 62)
                                    }
                                }
                            }
                            .padding(.horizontal, 16)
                        }
                    }

                    HStack(alignment: .top, spacing: 6) {
                        Image(systemName: "lock.fill")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                        Text("Opens the chat with this in the message box. Nothing is sent until you send it.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .padding(.horizontal, 20)
                    .padding(.bottom, 16)
                }
            }
            .padding(.top, 12)
        }
        }
    }

    private func projectRowButton(project: ExtensionSnapshot.ProjectRow) -> some View {
        Button {
            projectSearchQuery = ""
            selectedProject = project
        } label: {
            HStack(spacing: 10) {
                Image(systemName: "folder")
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 2) {
                    Text(project.name)
                        .font(.body.weight(.medium))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(projectSubtitle(project))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer()
                Image(systemName: "chevron.right")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.tertiary)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
        }
    }

    private func allProjectsPageBody(snapshot: ExtensionSnapshot) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 8) {
                    Button {
                        showingAllProjects = false
                    } label: {
                        Image(systemName: "chevron.left")
                            .font(.body.weight(.semibold))
                    }
                    Image(systemName: "folder")
                        .foregroundStyle(.secondary)
                    Text("All projects")
                        .font(.headline)
                    Spacer()
                }
                .padding(.horizontal, 16)
                VStack(spacing: 0) {
                    ForEach(snapshot.projects) { project in
                        projectRowButton(project: project)
                        Divider().padding(.leading, 16)
                    }
                }
                .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14))
                .padding(.horizontal, 16)
            }
            .padding(.top, 12)
        }
    }

    private func projectPageBody(snapshot: ExtensionSnapshot, project: ExtensionSnapshot.ProjectRow) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 8) {
                    Button {
                        selectedProject = nil
                    } label: {
                        Image(systemName: "chevron.left")
                            .font(.body.weight(.semibold))
                    }
                    Image(systemName: "folder")
                        .foregroundStyle(.secondary)
                    Text(project.name)
                        .font(.headline)
                        .lineLimit(1)
                    Spacer()
                }
                .padding(.horizontal, 16)

                HStack(spacing: 12) {
                    Button {
                        model.commit(
                            destination: .newDraft(
                                gatewayId: snapshot.gatewayId,
                                profile: nil,
                                projectId: project.projectId,
                                projectName: project.name,
                                projectPath: project.path
                            ),
                            displayTitle: "New chat in \(project.name)"
                        )
                    } label: {
                        HStack(spacing: 12) {
                            Circle()
                                .fill(Color(.tertiarySystemGroupedBackground))
                                .frame(width: 32, height: 32)
                                .overlay(
                                    Image(systemName: "plus")
                                        .font(.body.weight(.semibold))
                                        .foregroundStyle(.primary)
                                )
                            VStack(alignment: .leading, spacing: 2) {
                                Text("New chat in \(project.name)")
                                    .font(.body.weight(.medium))
                                    .foregroundStyle(.primary)
                                    .lineLimit(1)
                                Text("with Hermes")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                    Spacer()
                    if snapshot.bots.count > 1 {
                        Menu("Choose bot") {
                            ForEach(snapshot.bots) { bot in
                                Button(bot.label) {
                                    model.commit(
                                        destination: .newDraft(
                                            gatewayId: snapshot.gatewayId,
                                            profile: bot.profile,
                                            projectId: project.projectId,
                                            projectName: project.name,
                                            projectPath: project.path
                                        ),
                                        displayTitle: "New chat in \(project.name)"
                                    )
                                }
                            }
                        }
                        .font(.caption.weight(.medium))
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
                .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14))
                .padding(.horizontal, 16)

                TextField("Search project chats", text: $projectSearchQuery)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .padding(.horizontal, 12)
                    .padding(.vertical, 9)
                    .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 12))
                    .padding(.horizontal, 16)

                let projectChats = model.chats(in: project, query: projectSearchQuery)
                if projectChats.isEmpty {
                    Text(projectSearchQuery.isEmpty ? "No chats in \(project.name) yet." : "No matching chats.")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 20)
                } else {
                    VStack(spacing: 0) {
                        ForEach(projectChats) { chat in
                            Button {
                                model.commit(
                                    destination: .existingChat(
                                        gatewayId: snapshot.gatewayId,
                                        sessionId: chat.sessionId,
                                        profile: chat.profile,
                                        title: chat.title,
                                        projectName: project.name
                                    ),
                                    displayTitle: chat.title
                                )
                            } label: {
                                VStack(alignment: .leading, spacing: 2) {
                                    HStack(spacing: 6) {
                                        switch chat.rowMark {
                                        case "face":
                                            inlineBotDot(for: chat.profile, in: snapshot)
                                        case "calendar":
                                            Image(systemName: "calendar").font(.caption).foregroundStyle(.secondary).frame(width: 16, height: 16)
                                        case "mail":
                                            Image(systemName: "envelope").font(.caption).foregroundStyle(.secondary).frame(width: 16, height: 16)
                                        default:
                                            EmptyView()
                                        }
                                        Text(chat.title)
                                            .font(.body.weight(.medium))
                                            .foregroundStyle(.primary)
                                            .lineLimit(1)
                                        Spacer(minLength: 0)
                                    }
                                    Text(chatSubtitle(chat))
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                }
                                .padding(.horizontal, 16)
                                .padding(.vertical, 10)
                            }
                            Divider().padding(.leading, 16)
                        }
                    }
                    .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14))
                    .padding(.horizontal, 16)
                }
            }
            .padding(.top, 12)
        }
    }

    private func projectSubtitle(_ project: ExtensionSnapshot.ProjectRow) -> String {
        guard let lastActive = project.lastActive, lastActive > 0 else {
            return project.countLabel
        }
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .abbreviated
        let relative = formatter.localizedString(
            for: Date(timeIntervalSince1970: TimeInterval(lastActive)),
            relativeTo: Date()
        )
        return "\(project.countLabel) · \(relative)"
    }

    private var previewCard: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(model.rows) { row in
                HStack(spacing: 10) {
                    Image(systemName: iconName(for: row.kind))
                        .frame(width: 36, height: 36)
                        .background(
                            row.failureReason != nil ? Color.red.opacity(0.12) : Color(.tertiarySystemGroupedBackground),
                            in: RoundedRectangle(cornerRadius: 8)
                        )
                        .foregroundStyle(row.failureReason != nil ? .red : .secondary)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(row.displayName)
                            .font(.subheadline.weight(.medium))
                            .strikethrough(row.failureReason != nil, color: .red)
                            .foregroundStyle(row.failureReason != nil ? .secondary : .primary)
                            .lineLimit(1)
                        Text(row.subtitle)
                            .font(.caption)
                            .foregroundStyle(row.failureReason != nil ? .red : .secondary)
                            .lineLimit(1)
                    }
                    Spacer()
                }
            }
        }
        .padding(12)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14))
        .padding(.horizontal, 16)
    }

    private func newChatRow(snapshot: ExtensionSnapshot) -> some View {
        HStack(spacing: 12) {
            Button {
                model.commit(
                    destination: .newDraft(
                        gatewayId: snapshot.gatewayId,
                        profile: nil,
                        projectId: nil,
                        projectName: nil,
                        projectPath: nil
                    ),
                    displayTitle: "New chat"
                )
            } label: {
                HStack(spacing: 12) {
                    Circle()
                        .fill(Color(.tertiarySystemGroupedBackground))
                        .frame(width: 32, height: 32)
                        .overlay(
                            Image(systemName: "plus")
                                .font(.body.weight(.semibold))
                                .foregroundStyle(.primary)
                        )
                    VStack(alignment: .leading, spacing: 2) {
                        Text("New chat")
                            .font(.body.weight(.medium))
                            .foregroundStyle(.primary)
                        Text("with Hermes")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            Spacer()
            if snapshot.bots.count > 1 {
                Menu("Choose bot") {
                    ForEach(snapshot.bots) { bot in
                        Button(bot.label) {
                            model.commit(
                                destination: .newDraft(
                                    gatewayId: snapshot.gatewayId,
                                    profile: bot.profile,
                                    projectId: nil,
                                    projectName: nil,
                                    projectPath: nil
                                ),
                                displayTitle: "New chat with \(bot.label)"
                            )
                        }
                    }
                }
                .font(.caption.weight(.medium))
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14))
        .padding(.horizontal, 16)
    }

    private func inlineBotDot(for profile: String, in snapshot: ExtensionSnapshot) -> some View {
        let bot = snapshot.bots.first(where: { $0.profile.caseInsensitiveCompare(profile) == .orderedSame })
        return Circle()
            .fill(bot?.themed == false ? colorFromHex(bot?.colorHex ?? 0x1F2937) : Color.primary)
            .frame(width: 16, height: 16)
            .overlay(
                Text(String((bot?.label ?? "H").prefix(1)).uppercased())
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(bot?.themed == false ? colorFromHex(bot?.eyeHex ?? 0xFFFFFF) : Color(.systemBackground))
            )
    }

    private func chatSubtitle(_ chat: ExtensionSnapshot.ChatRow) -> String {
        guard let updatedAt = chat.updatedAt, updatedAt > 0 else {
            return chat.botLabel
        }
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .abbreviated
        let relative = formatter.localizedString(
            for: Date(timeIntervalSince1970: TimeInterval(updatedAt)),
            relativeTo: Date()
        )
        return "\(chat.botLabel) · \(relative)"
    }

    private func iconName(for kind: StagedShareKind) -> String {
        switch kind {
        case .image: return "photo"
        case .pdf, .document: return "doc.text"
        case .otherFile: return "doc"
        case .link: return "link"
        case .text: return "text.alignleft"
        }
    }

    private func colorFromHex(_ hex: UInt32) -> Color {
        let r = Double((hex >> 16) & 0xFF) / 255.0
        let g = Double((hex >> 8) & 0xFF) / 255.0
        let b = Double(hex & 0xFF) / 255.0
        return Color(red: r, green: g, blue: b)
    }
}
