import Foundation
import HermesCore

/// Files a chat message names (`ChatMessage.files`), the web links chats hold, and the chats cron
/// runs post to.
extension HermesAppModel {
    // MARK: - Files in messages

    /// How a click opens a message's file.
    enum MessageFileOpening: Equatable {
        /// Shown in the viewer sheet (text or an image) or the Preview pane (a web address, once
        /// the owner says so if its site is not trusted).
        case shown
        /// A copy on this Mac, for its default app (a PDF, audio, an archive).
        case local(URL)
        /// The gateway no longer has it (Hermes clears its cache of files sent in chats).
        case gone
        case failed
    }

    private func fileKey(_ t: SessionTarget, _ path: String) -> String { "\(t.ref.gatewayId)\u{1F}\(path)" }

    private static func isNotFound(_ error: Error) -> Bool {
        if case HermesError.Rpc(let code, _) = error { return code == 404 }
        return false
    }

    /// Record a read the gateway answered "not found"; `true` when it did.
    private func noteGone(_ t: SessionTarget, path: String, _ error: Error) -> Bool {
        guard Self.isNotFound(error) else { return false }
        messageFilesGone.insert(fileKey(t, path))
        return true
    }

    /// Resolve a gateway file reference to an absolute POSIX path on the gateway host, using the
    /// session's `cwd` for relative references. Returns `nil` for external `http(s)` URLs, unsafe
    /// references (`file://`, traversal, control chars, etc.), or relative paths without a valid
    /// absolute session `cwd`.
    func resolvedGatewayPath(_ t: SessionTarget, _ file: MessageFile) -> String? {
        let trimmed = file.path.trimmingCharacters(in: .whitespacesAndNewlines)
        switch classifyMessageFilePath(path: trimmed) {
        case .gatewayAbsolute:
            return workspaceContains(root: "/", path: trimmed) ? trimmed : nil
        case .gatewayRelative:
            guard let rawCwd = sessions[t.ref]?.info.cwd?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !rawCwd.isEmpty,
                  rawCwd == "/" || classifyMessageFilePath(path: rawCwd) == .gatewayAbsolute else {
                return nil
            }
            var base = rawCwd
            while base.hasSuffix("/") { base.removeLast() }
            let joined = "\(base)/\(trimmed)"
            guard classifyMessageFilePath(path: joined) == .gatewayAbsolute,
                  workspaceContains(root: "/", path: joined) else {
                return nil
            }
            return joined
        case .externalUrl, .unsafe:
            return nil
        }
    }

    /// Validated `http`/`https` URL for an external message file reference (for click-only open).
    /// Returns `nil` for `file://`, userinfo, other schemes, unsafe references, and gateway paths.
    static func externalMessageFileURL(_ file: MessageFile) -> URL? {
        let trimmed = file.path.trimmingCharacters(in: .whitespacesAndNewlines)
        guard classifyMessageFilePath(path: trimmed) == .externalUrl else {
            return nil
        }
        return MarkdownLinks.safeURL(from: trimmed)
    }

    /// Use the byte count from the existing file read when the row returns to view.
    func messageFileSize(_ t: SessionTarget, _ file: MessageFile) -> Int? {
        guard let path = resolvedGatewayPath(t, file) else { return nil }
        return messageFileSizes[fileKey(t, path)]
    }

    func isMessageFileKnownGone(_ t: SessionTarget, _ file: MessageFile) -> Bool {
        guard let path = resolvedGatewayPath(t, file) else { return false }
        return messageFilesGone.contains(fileKey(t, path))
    }

    /// Whether the gateway said a file a message names is no longer there. Asked once per gateway
    /// and path with a text read (the server has no existence check; a binary file answers at
    /// once, a text one with at most its 512 KB preview). An image is told by its preview read; a
    /// web address, an unsafe reference, or a path the app cannot read is never auto-fetched or
    /// called gone.
    func messageFileIsGone(_ t: SessionTarget, _ file: MessageFile) async -> Bool {
        guard let path = resolvedGatewayPath(t, file) else { return false }
        // D6: never run a root-`/` existence probe for HTML/SVG web documents.
        if classifyFilePreview(path: path) == .webDocument { return false }
        let key = fileKey(t, path)
        if messageFilesGone.contains(key) { return true }
        guard file.kind != .image, !messageFilesChecked.contains(key) else { return false }
        messageFilesChecked.insert(key)
        do {
            let text = try await client.fsReadText(gatewayId: t.ref.gatewayId, profile: t.profile, sessionId: t.ref.sessionId, root: "/", path: path)
            messageFileSizes[key] = Int(clamping: text.byteSize)
            return false
        } catch {
            return noteGone(t, path: path, error)
        }
    }

    /// Open a file a message names: an image or text in the viewer (read through the gateway), a
    /// web address in the Preview pane (only on explicit user action, and after the "Open Link?"
    /// popup unless its site is trusted), refusing `file://` and other unsafe references; anything
    /// else on the gateway is downloaded for the caller to open.
    func openMessageFile(_ t: SessionTarget, _ file: MessageFile) async -> MessageFileOpening {
        let trimmed = file.path.trimmingCharacters(in: .whitespacesAndNewlines)
        switch classifyMessageFilePath(path: trimmed) {
        case .externalUrl:
            guard let url = Self.externalMessageFileURL(file) else {
                lastError = "“\(file.name)” cannot be opened from a chat message."
                return .failed
            }
            openChatLink(url) { [weak self] _ in
                self?.openPreview(t.ref, source: trimmed, label: file.name, reveal: true)
            }
            return .shown
        case .unsafe:
            lastError = "“\(file.name)” cannot be opened from a chat message."
            return .failed
        case .gatewayAbsolute, .gatewayRelative:
            break
        }
        guard let path = resolvedGatewayPath(t, file) else {
            lastError = "“\(file.name)” is not an absolute path on the gateway host."
            return .failed
        }
        if messageFilesGone.contains(fileKey(t, path)) { return .gone }
        // D7: classify HTML/SVG BEFORE `.image` / `.document` (core classifies `.svg` as `.image`).
        if [FilePreviewKind.webDocument, .markdown].contains(classifyFilePreview(path: path)) {
            openPreview(t.ref, source: path, label: file.name, reveal: true, provenance: .file)
            return .shown
        }
        if file.kind == .image {
            await openFile(t, path: path, root: "/")
            return .shown
        }
        if file.kind == .document {
            do {
                let text = try await client.fsReadText(gatewayId: t.ref.gatewayId, profile: t.profile, sessionId: t.ref.sessionId, root: "/", path: path)
                if !text.binary {
                    await openFile(t, path: path, root: "/")
                    return .shown
                }
            } catch {
                if noteGone(t, path: path, error) { return .gone }
                lastError = error.hermesMessage
                return .failed
            }
        }
        let folder = Self.openedMessageFilesFolder()
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            let url = folder.appendingPathComponent(Self.localName(file))
            _ = try await client.fsDownload(gatewayId: t.ref.gatewayId, profile: t.profile, sessionId: t.ref.sessionId,
                                            root: "/", path: path, destination: url.path)
            return .local(url)
        } catch {
            try? FileManager.default.removeItem(at: folder)
            if noteGone(t, path: path, error) { return .gone }
            lastError = error.hermesMessage
            return .failed
        }
    }

    /// Remove temporary message file previews and export staging left behind by earlier runs.
    static func sweepMessageFilePreviews(in base: URL = FileManager.default.temporaryDirectory) {
        for folder in ["Hermes Files", "Hermes Downloads", "Hermes Exports"] {
            try? FileManager.default.removeItem(at: base.appendingPathComponent(folder, isDirectory: true))
        }
    }

    /// A safe single-component file name for a message's file.
    static func localName(_ file: MessageFile) -> String {
        SafeFileName.sanitize(file.name)
    }

    /// Whether a message's file can be downloaded: a safe path on the gateway host, never an
    /// external web address or an unsafe (`file://`, traversal, etc.) reference.
    static func canDownload(_ file: MessageFile) -> Bool {
        file.isGatewayPath
    }

    /// Save a copy of a file a message names where the user picks. The core streams it from the
    /// gateway to a temporary folder as it arrives (any size works, nothing is read into memory),
    /// then the user picks the place; the temporary copy goes either way. `true` when the gateway
    /// no longer has it.
    @discardableResult
    func downloadMessageFile(_ t: SessionTarget, _ file: MessageFile) async -> Bool {
        // The picker is modal: it would hide a waiting sudo / secret prompt.
        guard presentedSecureInput == nil else { return false }
        switch file.reference {
        case .externalUrl:
            return false
        case .unsafe:
            lastError = "“\(file.name)” cannot be downloaded from a chat message."
            return false
        case .gatewayAbsolute, .gatewayRelative:
            break
        }
        guard let path = resolvedGatewayPath(t, file) else {
            lastError = "“\(file.name)” is not an absolute path on the gateway host."
            return false
        }
        if messageFilesGone.contains(fileKey(t, path)) { return true }
        guard let fileSaver else {
            lastError = "Could not download “\(file.name)”: saving files is not available here."
            return false
        }
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("Hermes Downloads", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let url = folder.appendingPathComponent(Self.localName(file))
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            _ = try await client.fsDownload(gatewayId: t.ref.gatewayId, profile: t.profile, sessionId: t.ref.sessionId,
                                            root: "/", path: path, destination: url.path)
        } catch {
            if noteGone(t, path: path, error) { return true }
            lastError = "Could not download “\(file.name)”: \(error.hermesMessage)"
            return false
        }
        switch await fileSaver.export(url) {
        case .saved: lastNotice = "Saved “\(file.name)”"
        case .cancelled: break
        case .failed(let message): lastError = "Could not save “\(file.name)”: \(message)"
        }
        return false
    }

    /// Explicit "Open in Preview" action from a message file card's menu (HTML/SVG/images/PDF, D7).
    func openMessageFileInPreview(_ t: SessionTarget, _ file: MessageFile) {
        guard let path = resolvedGatewayPath(t, file) else {
            lastError = "“\(file.name)” cannot be opened in Preview."
            return
        }
        guard !messageFilesGone.contains(fileKey(t, path)) else { return }
        openPreview(t.ref, source: path, label: file.name, reveal: true, provenance: .file)
    }

    /// Use the same bounded cache for PDF covers and pictures. Only gateway files qualify.
    func messagePDF(_ t: SessionTarget, _ file: MessageFile) async -> Data? {
        guard let path = resolvedGatewayPath(t, file), path.lowercased().hasSuffix(".pdf") else { return nil }
        let key = fileKey(t, path)
        guard !messageFilesGone.contains(key) else { return nil }
        if let hit = messageImages.object(forKey: key as NSString) { return hit as Data }
        do {
            let stat = try await client.fsStat(gatewayId: t.ref.gatewayId, profile: t.profile,
                                               sessionId: t.ref.sessionId, root: "/", path: path)
            messageFileSizes[key] = Int(clamping: stat.size)
            guard stat.size <= 32 * 1024 * 1024, !Task.isCancelled else { return nil }
            let file = try await client.fsReadFile(gatewayId: t.ref.gatewayId, profile: t.profile,
                                                   sessionId: t.ref.sessionId, root: "/", path: path)
            messageImages.setObject(file.data as NSData, forKey: key as NSString, cost: file.data.count)
            return file.data
        } catch {
            _ = noteGone(t, path: path, error)
            return nil
        }
    }

    func messageImage(_ t: SessionTarget, _ file: MessageFile) async -> Data? {
        guard let path = resolvedGatewayPath(t, file) else { return nil }
        // D6: never run a root-`/` thumbnail probe on SVG/HTML web documents (`UIImage` can't decode SVG).
        if classifyFilePreview(path: path) == .webDocument { return nil }
        let keyString = fileKey(t, path)
        let key = keyString as NSString
        if let hit = messageImages.object(forKey: key) { return hit as Data }
        guard !messageFilesGone.contains(keyString) else { return nil }
        do {
            let image = try await client.fsReadImage(gatewayId: t.ref.gatewayId, profile: t.profile, sessionId: t.ref.sessionId, root: "/", path: path)
            messageImages.setObject(image.data as NSData, forKey: key, cost: image.data.count)
            return image.data
        } catch {
            _ = noteGone(t, path: path, error)
            return nil
        }
    }

    // MARK: - Links in chats

    /// Open a web link from a chat (a reply's Markdown, a message file that is a web address) on
    /// any gateway: at once when its site is trusted, else once the owner says so in the
    /// "Open Link?" popup (`pendingChatLink`). `open` takes it where the tap meant (Safari, the
    /// Preview pane). A link that is not a safe `http`/`https` link never opens.
    func openChatLink(_ url: URL, open: @escaping @MainActor (URL) -> Void) {
        guard let safe = MarkdownLinks.safeURL(from: url.absoluteString),
              let site = linkSite(url: safe.absoluteString) else { return }
        if linkIsTrusted(url: safe.absoluteString, trustedSites: trustedLinkSites) {
            open(safe)
        } else {
            pendingChatLink = PendingChatLink(url: safe, site: site, open: open)
        }
    }

    /// The popup's "Open" (once) or "Always Open Links to …" (`trustSite`: trust the site first).
    func openPendingChatLink(_ link: PendingChatLink, trustSite: Bool = false) {
        if pendingChatLink?.id == link.id { pendingChatLink = nil }
        if trustSite { trustLinkSite(link.site) }
        link.open(link.url)
    }

    // MARK: - Cron jobs

    /// Where each profile's cron jobs post, by profile name (from `cronJobs`).
    func cronDeliveries(gatewayId: String) -> [String: [CronDelivery]] {
        (cronJobs[gatewayId] ?? [:]).mapValues { $0.flatMap(\.deliveries) }
    }

    /// The gateway's cron jobs for the sidebar, soonest next run first (`CronJobEntry.sorted`);
    /// `nil` until a profile's jobs were read (a gateway without REST access has none to give).
    func cronJobEntries(gatewayId: String) -> [CronJobEntry]? {
        guard let byProfile = cronJobs[gatewayId] else { return nil }
        return CronJobEntry.sorted(byProfile.flatMap { profile, jobs in jobs.map { CronJobEntry(profile: profile, job: $0) } })
    }

    /// Ask each listed profile for its cron jobs: once per connection, again when a run newer
    /// than the last answer belongs to no known job (a job made since), and when `force` (the
    /// Cron Jobs section refreshing its schedule while it shows).
    func askForCronJobs(gatewayId: String, force: Bool = false) {
        guard !isShutDown, gateway(gatewayId) != nil else { return }
        let lifecycle = lifecycleGeneration
        for group in sidebar[gatewayId] ?? [] {
            let scope = ProfileScope(gatewayId: gatewayId, profile: group.profile.name)
            if !force, let asked = cronJobsAsked[scope] {
                let known = cronJobs[gatewayId]?[scope.profile] ?? []
                let since = UInt64(asked.timeIntervalSince1970)
                let unknownNewRun = group.sessions.contains {
                    $0.isCronSession && ($0.startedAt ?? 0) > since && cronRunJob(run: $0, jobs: known) == nil
                }
                guard unknownNewRun else { continue }
            }
            cronJobsAsked[scope] = Date()
            Task { [weak self] in
                guard let self, self.isLifecycleActive(lifecycle), self.gateway(gatewayId) != nil else { return }
                guard let jobs = try? await self.client.cronJobs(gatewayId: gatewayId, profile: scope.profile),
                      self.isLifecycleActive(lifecycle), self.gateway(gatewayId) != nil
                else { return }
                self.cronJobs[gatewayId, default: [:]][scope.profile] = jobs
            }
        }
    }

    /// Run a job now, or pause or resume it (desktop's sidebar actions). The job comes back
    /// changed and replaces the listed one; run now answers only once the run is over (a 409
    /// when it already runs).
    func cronJobAction(gatewayId: String, _ entry: CronJobEntry, _ action: CronJobAction) async {
        guard action != .delete, !cronJobsBusy.contains(entry.id) else { return }
        cronJobsBusy.insert(entry.id)
        defer { cronJobsBusy.remove(entry.id) }
        do {
            guard let job = try await client.cronJobAction(gatewayId: gatewayId, profile: entry.profile, jobId: entry.job.id, action: action)
            else { return }
            if let at = cronJobs[gatewayId]?[entry.profile]?.firstIndex(where: { $0.id == job.id }) {
                cronJobs[gatewayId]?[entry.profile]?[at] = job
            }
            switch action {
            case .runNow: lastNotice = job.lastStatus.map { "“\(job.title)” ran (\($0))." } ?? "“\(job.title)” ran."
            case .pause: lastNotice = "Paused “\(job.title)”."
            case .resume: lastNotice = "Resumed “\(job.title)”."
            case .delete: break
            }
        } catch {
            lastError = error.hermesMessage
        }
    }

    /// Delete a job after its confirmation (`PendingConfirmation.Kind.deleteCronJob`).
    func deleteCronJob(_ scope: ProfileScope, jobId: String, title: String) async {
        do {
            _ = try await client.cronJobAction(gatewayId: scope.gatewayId, profile: scope.profile, jobId: jobId, action: .delete)
            cronJobs[scope.gatewayId]?[scope.profile]?.removeAll { $0.id == jobId }
            lastNotice = "Deleted the cron job “\(title)”."
        } catch {
            lastError = error.hermesMessage
        }
    }

    /// A job's latest runs, newest first; `nil` when they could not be read.
    func cronJobRuns(gatewayId: String, profile: String, jobId: String, limit: UInt32 = 5) async -> [CronRun]? {
        try? await client.cronJobRuns(gatewayId: gatewayId, profile: profile, jobId: jobId, limit: limit)
    }
}

/// A web link from a chat that waits for the owner's answer in the "Open Link?" popup.
struct PendingChatLink: Identifiable {
    let id = UUID()
    let url: URL
    /// What "Always Open Links to …" trusts (`linkSite`).
    let site: String
    /// Opens the link where the tap meant it to go.
    let open: @MainActor (URL) -> Void
}

/// One cron job in the sidebar, with the profile it belongs to.
struct CronJobEntry: Identifiable, Equatable {
    let profile: String
    let job: CronJob
    /// Read once: the sidebar sorts by it on every redraw.
    let nextRun: Date?
    var id: String { "\(profile)\u{1F}\(job.id)" }

    init(profile: String, job: CronJob) {
        self.profile = profile
        self.job = job
        nextRun = CronSchedule.date(job.nextRunAt)
    }

    /// Desktop's order: the soonest next run first, jobs with none after, then by name.
    static func sorted(_ entries: [Self]) -> [Self] {
        entries.sorted { a, b in
            switch (a.nextRun, b.nextRun) {
            case let (x?, y?) where x != y: return x < y
            case (nil, _?): return false
            case (_?, nil): return true
            default: return a.job.title.localizedCaseInsensitiveCompare(b.job.title) == .orderedAscending
            }
        }
    }
}

/// How the sidebar words a job's schedule (desktop's `job-state.ts`).
enum CronSchedule {
    /// States with no next run to count down to.
    static let inactive: Set<String> = ["completed", "disabled", "error", "paused"]
    /// A busy scheduler tick may fire this late (`_OVERDUE_GRACE_SECONDS`).
    static let overdueGrace: TimeInterval = 15 * 60

    private static let withFraction = Date.ISO8601FormatStyle(includingFractionalSeconds: true)
    private static let whole = Date.ISO8601FormatStyle()

    /// A scheduler time ("2026-11-12T00:05:00.5+00:00"). A format style, not a new
    /// `ISO8601DateFormatter` per call: making one costs ~0.3 ms, and the sidebar parses on redraw.
    static func date(_ iso: String?) -> Date? {
        guard let iso, !iso.isEmpty else { return nil }
        return (try? withFraction.parse(iso)) ?? (try? whole.parse(iso))
    }

    /// The state for an inactive job ("Paused"), else when it runs next ("in 3h"), "overdue"
    /// past the grace (a stopped scheduler's only trace), or "—" with no next run.
    static func meta(_ job: CronJob, now: Date = Date()) -> String {
        if inactive.contains(job.state) { return job.state.capitalized }
        guard let next = date(job.nextRunAt) else { return "—" }
        let seconds = next.timeIntervalSince(now)
        if seconds < -overdueGrace { return "overdue" }
        if seconds < 60 { return "now" }
        if seconds < 3600 { return "in \(Int(seconds / 60))m" }
        if seconds < 86_400 { return "in \(Int(seconds / 3600))h" }
        return "in \(Int(seconds / 86_400))d"
    }
}
