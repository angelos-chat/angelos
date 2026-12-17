import Foundation
import HermesCore

/// Phase 3: the right rail. Every pane acts on the focused pane's session (`railTarget`) and
/// keeps its state per session, so several sessions on several gateways each keep their own
/// tree, previews, diffs, processes and checkpoints. Everything is read from the gateway:
///
/// * Files / Review: `/api/fs/*`, `/api/git/*` (`hermes_cli/web_routers/files.py`, `git.py`),
///   only for a chat in a stored project, rooted at the project's folder and confined to it by
///   the core before anything is sent.
/// * Preview: `preview.open` / `preview.close` events; loopback pages are forwarded through the
///   gateway's SSH connection, never loaded from this Mac's own loopback.
/// * Agents & Processes: `subagent.*` events and methods, `process.*` (`gateway/session_ancillary.py`).
/// * Checkpoints: `rollback.*` (`gateway/session_tui_ops.py`).
/// * Artifacts: the session's transcript, scanned as desktop's Artifacts view scans it.
///
/// Write actions (stage, unstage, revert, kill, stop, restore) always ask first
/// (`PendingConfirmation`).
extension HermesAppModel {
    enum GitWrite: Sendable {
        case stage, unstage, revert
    }

    // MARK: - Routing

    /// The session the rail shows: the focused pane's (a draft tab has none yet).
    var railTarget: SessionTarget? { focusedTarget }

    /// The pane shown: Routines only while Bots mode is on (it falls back to Details otherwise).
    var railPane: RailPane {
        preferences.railPane == .routines && preferences.sidebarMode != .bots ? .details : preferences.railPane
    }

    var railPanes: [RailPane] { RailPane.offered(in: preferences.sidebarMode) }

    var isRailVisible: Bool { preferences.inspectorVisible }

    /// Show `pane` for the focused session and load it if it has not been loaded.
    func showRail(_ pane: RailPane) {
        setRailPane(pane)
        Task { await loadRailPane(pane) }
    }

    func toggleRail() {
        setInspectorVisible(!preferences.inspectorVisible)
        if preferences.inspectorVisible { Task { await loadRailPane(railPane) } }
    }

    /// Load what `pane` shows for the focused session, unless it is loaded already; `force` reloads.
    func loadRailPane(_ pane: RailPane, force: Bool = false) async {
        if pane == .routines {
            // The bot's, not the session's: it has no session target of its own.
            if let owner = routinesOwner, force || bots.routines[owner.id] == nil { await loadRoutines(owner) }
            return
        }
        guard let t = railTarget, isConnected(t.ref.gatewayId) else { return }
        switch pane {
        case .details, .preview, .routines:
            break
        case .files:
            if force || rail.files[t.ref] == nil { await refreshFiles(t) }
        case .review:
            if force || rail.reviews[t.ref] == nil { await refreshReview(t) }
        case .artifacts:
            if force || rail.artifacts[t.ref] == nil { await refreshArtifacts(t) }
        case .activity:
            // The processes are also read when the session opens (the background indicator);
            // the pane itself is loaded once its roster was.
            if force || rail.activity[t.ref]?.roster == nil { await refreshActivity(t) }
        case .rollback:
            if force || rail.rollback[t.ref] == nil { await refreshCheckpoints(t) }
        }
    }

    /// A rail action names a session by ref; its profile is the open tab's.
    func railTarget(for ref: SessionRef) -> SessionTarget? {
        guard let profile = sessions[ref]?.profile ?? tabs.first(where: { $0.ref == ref })?.profile else { return nil }
        return target(ref, profile: profile, title: nil)
    }

    // MARK: - Project

    /// The ids the project tree may list a chat by: its runtime id and its stored one.
    func projectSessionIds(_ ref: SessionRef) -> [String] {
        var ids = [ref.sessionId]
        if let stored = sessions[ref]?.storedSessionId { ids.append(stored) }
        return ids
    }

    /// The chat's stored project as last read: nil outside one, or before the projects are read.
    func workspaceProject(_ t: SessionTarget) -> ProjectFolders? {
        let scope = ProfileScope(gatewayId: t.ref.gatewayId, profile: t.profile)
        return ProjectFolders(sessionIds: projectSessionIds(t.ref), tree: projectTrees[scope]?.value,
                              stored: storedProjects[scope]?.value)
    }

    /// Read the profile's projects unless they are read already, or once more when the tree does
    /// not list the chat (it was read before the chat existed), then follow them (`syncProject`).
    @discardableResult
    func loadProject(_ t: SessionTarget) async -> ProjectRoot? {
        let scope = ProfileScope(gatewayId: t.ref.gatewayId, profile: t.profile)
        if projectTrees[scope]?.value == nil || storedProjects[scope]?.value == nil {
            await refreshProjectTree(scope)
        }
        let ids = projectSessionIds(t.ref)
        if let tree = projectTrees[scope]?.value,
           !tree.projects.contains(where: { $0.sessionIds.contains(where: ids.contains) }),
           rail.projectRereads.insert(t.ref).inserted {
            await refreshProjectTree(scope)
        }
        return syncProject(t)
    }

    /// Follow the chat's project as last read. A rename keeps the folder shown; a folder taken out
    /// falls back to the primary, and its tree and changes go to be read afresh; a chat out of
    /// every project (moved out, or its project archived or deleted) drops Files and Changes.
    @discardableResult
    func syncProject(_ t: SessionTarget) -> ProjectRoot? {
        let ref = t.ref
        guard isOpen(ref) else { return nil }
        let previous = rail.projectRoots[ref]
        guard let project = workspaceProject(t),
              let folder = ProjectRoot.folder(after: previous, in: project, cwd: sessions[ref]?.info.cwd)
        else {
            if previous != nil || rail.files[ref] != nil || rail.reviews[ref] != nil {
                rail.projectRoots[ref] = nil
                rail.files[ref] = nil
                rail.reviews[ref] = nil
            }
            return nil
        }
        let root = ProjectRoot(project: project, folder: folder)
        guard root != previous else { return root }
        if let previous, previous.folder != folder {
            rail.files[ref] = nil
            rail.reviews[ref] = nil
        }
        rail.projectRoots[ref] = root
        return root
    }

    /// Show another of the project's folders in Files and Changes, which read it afresh.
    func chooseProjectFolder(_ t: SessionTarget, folder: String) {
        guard var root = rail.projectRoots[t.ref], folder != root.folder, root.project.folders.contains(folder) else { return }
        root.folder = folder
        rail.projectRoots[t.ref] = root
        rail.files[t.ref] = nil
        rail.reviews[t.ref] = nil
    }

    // MARK: - Files

    func refreshFiles(_ t: SessionTarget) async {
        guard isOpen(t.ref) else { return }
        // The chat's project folder, never its working folder or the gateway's home folder.
        guard let root = await loadProject(t)?.folder, isOpen(t.ref) else { return }
        var pane = rail.files[t.ref] ?? FilesPane()
        pane.root = .loaded(root)
        pane.listings = [:]
        rail.files[t.ref] = pane
        await loadFolder(t, path: root)
        // Folders that were open stay open (and are read again).
        for folder in rail.files[t.ref]?.expanded.sorted() ?? [] where folder != root && workspaceContains(root: root, path: folder) {
            await loadFolder(t, path: folder)
        }
    }

    /// One folder's entries (lazily, when it is first expanded).
    func loadFolder(_ t: SessionTarget, path: String) async {
        guard let root = rail.files[t.ref]?.rootPath else { return }
        rail.files[t.ref]?.listings[path] = .loading
        let result: LoadState<[FsEntry]>
        do {
            let listing = try await client.fsList(gatewayId: t.ref.gatewayId, profile: t.profile, root: root, path: path)
            if let code = listing.error, listing.entries.isEmpty {
                result = .failed(Self.listingError(code))
            } else {
                result = .loaded(listing.entries)
            }
        } catch {
            result = .failed(error.hermesMessage)
        }
        // A refresh or a close meanwhile: this answer belongs to a tree that is gone.
        guard rail.files[t.ref]?.rootPath == root else { return }
        rail.files[t.ref]?.listings[path] = result
    }

    static func listingError(_ code: String) -> String { fsListingErrorMessage(code: code) }

    func toggleFolder(_ t: SessionTarget, path: String) async {
        guard rail.files[t.ref] != nil else { return }
        if rail.files[t.ref]?.expanded.contains(path) == true {
            rail.files[t.ref]?.expanded.remove(path)
            return
        }
        rail.files[t.ref]?.expanded.insert(path)
        switch rail.files[t.ref]?.listings[path] {
        case .loaded?, .loading?: break
        default: await loadFolder(t, path: path)
        }
    }

    /// Open a file read-only: an image is shown as an image, anything else as highlighted text
    /// (the server's first 512 KB). `root` is the folder the read is confined to: the session's
    /// folder for the tree, `/` for a path the gateway itself named (an artifact, a preview).
    func openFile(_ t: SessionTarget, path: String, root: String? = nil) async {
        // The viewer is a sheet: it waits while a sudo / secret prompt shows (`opensSheetsNow`).
        guard opensSheetsNow else { return }
        if let existing = rail.openFile, existing.hasUnsavedChanges || existing.saving {
            lastNotice = "Finish or discard the edit in the other window first."
            return
        }
        let root = root ?? rail.files[t.ref]?.rootPath ?? "/"
        if rail.files[t.ref] != nil { rail.files[t.ref]?.selected = path }
        let file = OpenFile(ref: t.ref, profile: t.profile, root: root, path: path)
        rail.openFile = file
        syncModalQueue()
        let content = await readFileContent(t, root: root, path: path)
        guard rail.openFile?.id == file.id,
              rail.openFile?.applyContent(content, forRevision: file.revision) == true else { return }
        if case .loaded(.text) = content {
            launchLoadOpenFileGutter(t, openId: file.id, revision: file.revision, root: root, path: path)
        }
    }

    func closeOpenFile() {
        rail.openFile = nil
        syncModalQueue()
    }

    func beginEditingOpenFile() {
        guard var open = rail.openFile, let loaded = open.loadedText else { return }
        open.draftText = loaded
        open.saveError = nil
        open.isEditing = true
        rail.openFile = open
    }

    func updateOpenFileDraft(_ text: String) {
        guard rail.openFile?.isEditing == true else { return }
        rail.openFile?.draftText = text
    }

    /// Whether `FileViewerSheet` (not `RootView`, which sits beneath the sheet) owns the active
    /// write confirmation alert for `file`.
    func sheetOwnsWriteConfirmation(for file: OpenFile) -> Bool {
        guard case let .writeFile(t, _, path, _, _)? = pendingConfirmation?.kind else { return false }
        return t.ref == file.ref && path == file.path
    }

    func cancelEditingOpenFile() {
        guard var open = rail.openFile else { return }
        open.isEditing = false
        open.draftText = open.loadedText ?? ""
        open.saveError = nil
        rail.openFile = open
    }

    func reloadOpenFile() async {
        guard let open = rail.openFile, !open.saving,
              let t = railTarget(for: open.ref) ?? (isOpen(open.ref) ? target(open.ref, profile: open.profile, title: nil) : nil)
        else { return }
        let id = open.id, startRev = open.revision
        let reloaded = await readFileContent(t, root: open.root, path: open.path)
        guard var updated = rail.openFile, updated.id == id, updated.revision == startRev, !updated.saving else { return }
        if case .failed(let message) = reloaded, updated.content.value != nil {
            updated.saveError = "Could not reload: \(message)"
            rail.openFile = updated
            return
        }
        let nextRev = startRev &+ 1
        updated.revision = nextRev
        updated.gutterMarks = []
        updated.saveError = nil
        updated.content = reloaded
        if let text = updated.loadedText { updated.draftText = text }
        updated.isEditing = false
        rail.openFile = updated
        if case .loaded(.text) = reloaded {
            launchLoadOpenFileGutter(t, openId: id, revision: nextRev, root: open.root, path: open.path)
        }
    }

    /// Ask for confirmation before writing an edited file back through `/api/fs/write-text`.
    func requestSaveOpenFile(content: String) {
        guard let open = rail.openFile, let loaded = open.loadedText else { return }
        guard isConnected(open.ref.gatewayId) else {
            let message = "Cannot save while the gateway is disconnected."
            rail.openFile?.saveError = message
            lastError = message
            return
        }
        var updated = open
        updated.draftText = content
        updated.saveError = nil
        rail.openFile = updated
        let t = railTarget(for: open.ref) ?? SessionTarget(ref: open.ref, profile: open.profile, title: title(for: open.ref, fallback: nil))
        pendingConfirmation = PendingConfirmation(kind: .writeFile(t, root: open.root, path: open.path, expectedOriginal: loaded, content: content))
    }

    func saveEditedFile(_ t: SessionTarget, root: String, path: String, expectedOriginal: String?, content: String) async {
        let openId = (rail.openFile?.ref == t.ref && rail.openFile?.path == path) ? rail.openFile?.id : nil
        guard isConnected(t.ref.gatewayId) else {
            let message = "Cannot save while the gateway is disconnected."
            if let openId, rail.openFile?.id == openId {
                rail.openFile?.saveError = message
            }
            lastError = message
            return
        }
        if openId != nil {
            rail.openFile?.saving = true
            rail.openFile?.saveError = nil
        }
        defer {
            if let openId, rail.openFile?.id == openId {
                rail.openFile?.saving = false
            }
        }
        do {
            // Re-read first to catch remote edits before overwriting (`files.py:1093`).
            if let expectedOriginal {
                let latest = try await client.fsReadText(
                    gatewayId: t.ref.gatewayId, profile: t.profile, sessionId: t.ref.sessionId, root: root, path: path
                )
                if !fileIsEditable(file: latest) || latest.text != expectedOriginal {
                    let message = "This file changed on the gateway host since you opened it. Reload before saving."
                    if let openId, rail.openFile?.id == openId {
                        rail.openFile?.saveError = message
                    }
                    lastError = message
                    return
                }
            }
            let outcome = try await client.fsWriteText(
                gatewayId: t.ref.gatewayId, profile: t.profile, sessionId: t.ref.sessionId, root: root, path: path, content: content
            )
            guard outcome.ok else {
                let message = "The gateway refused to save this file."
                if let openId, rail.openFile?.id == openId {
                    rail.openFile?.saveError = message
                }
                lastError = message
                return
            }
            if let openId, rail.openFile?.id == openId {
                let nextRev = (rail.openFile?.revision ?? 0) &+ 1
                rail.openFile?.revision = nextRev
                rail.openFile?.gutterMarks = []
                let refreshed = await readFileContent(t, root: root, path: path)
                if rail.openFile?.id == openId, rail.openFile?.revision == nextRev {
                    var next = rail.openFile!
                    next.content = refreshed
                    next.draftText = content
                    next.isEditing = false
                    next.saveError = nil
                    rail.openFile = next
                    if case .loaded(.text) = refreshed {
                        launchLoadOpenFileGutter(t, openId: openId, revision: nextRev, root: root, path: path)
                    }
                }
            }
            let name = path.split(separator: "/").last.map(String.init) ?? path
            lastNotice = "Saved “\(name)” (\(outcome.byteSize) bytes)."
            if rail.reviews[t.ref] != nil {
                await refreshReview(t)
            }
        } catch {
            let msg = error.hermesMessage
            if let openId, rail.openFile?.id == openId {
                rail.openFile?.saveError = msg
            }
            lastError = msg
        }
    }

    func readFileContent(_ t: SessionTarget, root: String, path: String) async -> LoadState<FileContent> {
        do {
            if FileKinds.isImage(path) {
                let image = try await client.fsReadImage(gatewayId: t.ref.gatewayId, profile: t.profile, sessionId: t.ref.sessionId, root: root, path: path)
                return .loaded(.image(image))
            }
            let text = try await client.fsReadText(gatewayId: t.ref.gatewayId, profile: t.profile, sessionId: t.ref.sessionId, root: root, path: path)
            if text.binary {
                return .failed("This file is binary (\(text.mimeType)); the viewer shows text and images only.")
            }
            let code = await CodeDocument.highlightOffMain(file: text, path: path)
            return .loaded(.text(text, code: code))
        } catch {
            return .failed(error.hermesMessage)
        }
    }

    /// Best-effort open-file diff gutter for workspace files (D7): runs independently, never sets
    /// an error banner, and drops stale results if the file closed or moved to a newer revision.
    private func launchLoadOpenFileGutter(_ t: SessionTarget, openId: UUID, revision: UInt64, root: String, path: String) {
        guard root != "/", !isShutDown, isConnected(t.ref.gatewayId) else { return }
        let lifecycle = lifecycleGeneration, client = self.client
        let review = rail.reviews[t.ref]
        let cachedRepo = review?.repo
        let reviewFiles = (review?.scope == .uncommitted) ? review?.files.value : nil
        Task { [weak self] in
            do {
                let repo: String? = if let cachedRepo, workspaceContains(root: cachedRepo, path: path) { cachedRepo }
                    else { try await client.fsGitRoot(gatewayId: t.ref.gatewayId, profile: t.profile, path: root) }
                guard let repo, let rel = workspaceRelativePath(root: repo, path: path), !rel.isEmpty else { return }
                var unified = try await client.gitReviewDiff(gatewayId: t.ref.gatewayId, profile: t.profile, repo: repo, file: rel, scope: "uncommitted", staged: false)
                if unified.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                   reviewFiles.map({ $0.contains { $0.path == rel && $0.staged } }) ?? true {
                    unified = try await client.gitReviewDiff(gatewayId: t.ref.gatewayId, profile: t.profile, repo: repo, file: rel, scope: "uncommitted", staged: true)
                }
                let marks: [DiffGutterMark] = unified.isEmpty ? [] : await Task.detached(priority: .utility) { diffGutterMarks(unifiedDiff: unified) }.value
                await MainActor.run {
                    guard let self, self.isLifecycleActive(lifecycle), self.rail.openFile?.id == openId else { return }
                    _ = self.rail.openFile?.applyGutterMarks(marks, forRevision: revision)
                }
            } catch {}
        }
    }

    /// Put a `@file:` / `@folder:` reference to `path` into the composer of the tab showing the
    /// session (the focused one when it does): relative to the session's folder, quoted as the
    /// gateway quotes refs.
    func insertReference(_ t: SessionTarget, path: String, isDirectory: Bool) {
        let root = rail.files[t.ref]?.rootPath ?? sessions[t.ref]?.info.cwd ?? "/"
        guard let reference = workspaceReference(root: root, path: path, isDirectory: isDirectory) else {
            lastError = "“\(path)” is not a path on the gateway host that can be referenced."
            return
        }
        let tabId = focusedTab?.ref == t.ref ? focusedTabId : tabs.first(where: { $0.ref == t.ref })?.id
        guard let tabId else { return }
        appendToComposer(reference, tabId: tabId)
    }

    /// Append `text` to a composer's draft (a space before it when needed) and focus it.
    func appendToComposer(_ text: String, tabId: ChatTab.ID) {
        let current = draft(for: tabId)
        let separator = current.isEmpty || current.last?.isWhitespace == true ? "" : " "
        setDraft(current + separator + text + " ", for: tabId)
        composerFocusRequest = tabId
    }

    /// Show `path` in the Files tree: open every folder above it and select it.
    func revealInFiles(_ t: SessionTarget, path: String) async {
        setRailPane(.files)
        if rail.files[t.ref]?.rootPath == nil { await refreshFiles(t) }
        guard let root = rail.files[t.ref]?.rootPath else { return }
        guard workspaceContains(root: root, path: path) else {
            lastError = "“\(path)” is outside the session’s folder (\(root))."
            return
        }
        var folders: [String] = []
        var current = workspaceParent(path: path)
        while let folder = current, workspaceContains(root: root, path: folder), folder != root {
            folders.insert(folder, at: 0)
            current = workspaceParent(path: folder)
        }
        for folder in folders {
            rail.files[t.ref]?.expanded.insert(folder)
            if rail.files[t.ref]?.listings[folder]?.value == nil { await loadFolder(t, path: folder) }
        }
        rail.files[t.ref]?.selected = path
    }

    // MARK: - Preview cleanup (lifecycle lives in `HermesAppModel+Preview.swift`)

    /// A session's last tab closed: forget its rail, stop its pending refreshes, and close the
    /// preview forwards no other session's tab uses.
    func forgetRail(_ ref: SessionRef) {
        cleanupPreview(for: ref)
        changingPreviewTabs(gatewayId: ref.gatewayId) { rail.forget(ref) }
        syncModalQueue()
        stopWorkspaceActivityPoller(for: ref)
        for key in railRefreshTasks.keys where key.ref == ref {
            railRefreshTasks.removeValue(forKey: key)?.cancel()
        }
    }

    /// A gateway was removed (its tunnel, and so its forwards, are gone with it).
    func forgetRail(gatewayId: String) {
        cleanupPreview(gatewayId: gatewayId)
        rail.forgetGateway(gatewayId)
        syncModalQueue()
        stopWorkspaceActivityPollers(gatewayId: gatewayId)
        for key in railRefreshTasks.keys where key.ref.gatewayId == gatewayId {
            railRefreshTasks.removeValue(forKey: key)?.cancel()
        }
    }

    // MARK: - Events

    /// The rail's share of a session event (the transcript's is `SessionState.apply`).
    func railDidReceive(_ ref: SessionRef, _ event: SessionEvent) {
        switch event {
        case let .subagent(eventType, update):
            // A late event for a closed session must not recreate its pane (as every loader checks).
            guard isOpen(ref) else { return }
            rail.activity[ref, default: ActivityPane()].apply(eventType, update)
        case let .agentTerminalOutput(processId, chunk):
            guard isOpen(ref) else { return }
            var pane = rail.activity[ref] ?? ActivityPane()
            pane.terminalStreams.append(processId: processId, chunk: chunk)
            rail.activity[ref] = pane
        case let .terminalClose(processId):
            guard isOpen(ref) else { return }
            var pane = rail.activity[ref] ?? ActivityPane()
            pane.terminalStreams.close(processId: processId)
            let knownProcess = pane.processes?.value?.contains(where: { $0.processId == processId }) ?? false
            rail.activity[ref] = pane
            if knownProcess { scheduleRailRefresh(ref, .activity) }
        case let .previewOpen(url, label):
            // D5: reveal only when this chat or its Workspace is on screen, app active, and no
            // secure-input or pending approval prompt is waiting; any other chat gets the tab quietly.
            openPreview(ref, source: url, label: label, reveal: canRevealPreview(for: ref, fromAgent: true), provenance: .address)
        case .previewClose(let url):
            // D5: gate on "this chat or its Workspace is on screen" (fixes nil `selectedTab` while Workspace covers chat).
            guard canClosePreviewFromAgent(ref) else { return }
            closePreviews(ref, matching: url)
        case let .toolComplete(_, name, _, _, inlineDiff, _, _):
            if inlineDiff != nil || Self.changesFiles(name) {
                if rail.reviews[ref] != nil { scheduleRailRefresh(ref, .review) }
                reconcilePreviewStat(ref)
            }
            // Only terminal and process calls start or reap background processes: re-read them
            // whether or not the pane is open, as desktop's status stack does
            // (`use-message-stream/gateway-event/tools.ts:197-202`).
            if name == "terminal" || name.hasPrefix("process") { scheduleRailRefresh(ref, .activity) }
        case .messageComplete:
            if rail.reviews[ref] != nil { scheduleRailRefresh(ref, .review) }
            if rail.activity[ref]?.roster != nil || !backgroundActivity(ref).isEmpty { scheduleRailRefresh(ref, .activity) }
        case let .status(kind, _) where kind == "process":
            // The gateway's notification poller announced a background completion or a watch
            // match (`gateway-event/status.ts:149-152`).
            scheduleRailRefresh(ref, .activity)
        default:
            break
        }
    }

    /// What a session has going on in the background: processes still running on the gateway
    /// host and subagents still working (desktop's composer status stack,
    /// `store/composer-status.ts:26-28`, `:229-271`). Empty when nothing runs.
    func backgroundActivity(_ ref: SessionRef) -> BackgroundActivity {
        let pane = rail.activity[ref]
        return BackgroundActivity(
            processes: pane?.processes?.value?.filter { $0.status == "running" } ?? [],
            subagents: pane?.subagents.filter { !$0.isTerminal } ?? []
        )
    }

    /// While a session on screen has a background process running, re-read its processes every
    /// 5 s (desktop: `status-stack/index.tsx:188-202`, visible panes only). The chat view runs it.
    func pollBackgroundProcesses(_ ref: SessionRef, every interval: Duration = .seconds(5)) async {
        while !Task.isCancelled {
            try? await Task.sleep(for: interval)
            guard !Task.isCancelled, !isShutDown, isOpen(ref) else { return }
            guard isAppActive, !backgroundActivity(ref).processes.isEmpty, isConnected(ref.gatewayId), let t = railTarget(for: ref) else { continue }
            await refreshProcesses(t)
        }
    }

    static func changesFiles(_ tool: String) -> Bool {
        ["write_file", "patch", "edit_file", "apply_patch", "terminal", "create_file", "delete_file", "move_file"].contains(tool)
    }

    /// A refresh of `pane` for `ref` shortly after (events come in bursts).
    func scheduleRailRefresh(_ ref: SessionRef, _ pane: RailPane, delay: Duration = .milliseconds(300)) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        let key = RailRefreshKey(ref: ref, pane: pane)
        railRefreshTasks[key]?.cancel()
        railRefreshTasks[key] = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled, let self, self.isLifecycleActive(lifecycle) else { return }
            self.railRefreshTasks[key] = nil
            guard self.isOpen(ref), let t = self.railTarget(for: ref), self.isConnected(ref.gatewayId) else { return }
            switch pane {
            case .review: await self.refreshReview(t)
            case .activity: await self.refreshActivity(t)
            default: break
            }
        }
    }

    // MARK: - Review

    func refreshReview(_ t: SessionTarget) async {
        guard isOpen(t.ref) else { return }
        // The chat's project folder, never its working folder or the gateway's home folder.
        guard let folder = await loadProject(t)?.folder, isOpen(t.ref) else { return }
        var pane = rail.reviews[t.ref] ?? ReviewPane()
        if pane.files.value == nil { pane.files = .loading }
        rail.reviews[t.ref] = pane
        let scope = pane.scope
        do {
            // git names files relative to the repository root (`web_git.py:81/116`) and the routes
            // read `file` relative to the `path` sent (`git.py:136`): from a subfolder of the repo
            // the same name is another file. So every git call names the root (`/api/fs/git-root`).
            let root = try await client.fsGitRoot(gatewayId: t.ref.gatewayId, profile: t.profile, path: folder)
            guard isOpen(t.ref), rail.reviews[t.ref] != nil else { return }
            guard let repo = root else {
                rail.reviews[t.ref]?.repo = nil
                rail.reviews[t.ref]?.status = nil
                rail.reviews[t.ref]?.isRepo = false
                rail.reviews[t.ref]?.files = .loaded([])
                rail.reviews[t.ref]?.selected = nil
                rail.reviews[t.ref]?.diff = nil
                return
            }
            let status = try await client.gitStatus(gatewayId: t.ref.gatewayId, profile: t.profile, repo: repo)
            guard isOpen(t.ref), rail.reviews[t.ref] != nil else { return }
            rail.reviews[t.ref]?.repo = repo
            rail.reviews[t.ref]?.status = status
            guard status != nil else {
                rail.reviews[t.ref]?.isRepo = false
                rail.reviews[t.ref]?.files = .loaded([])
                rail.reviews[t.ref]?.selected = nil
                rail.reviews[t.ref]?.diff = nil
                return
            }
            rail.reviews[t.ref]?.isRepo = true
            let list = try await client.gitReviewList(gatewayId: t.ref.gatewayId, profile: t.profile, repo: repo, scope: scope.rawValue)
            guard rail.reviews[t.ref]?.scope == scope else { return }
            rail.reviews[t.ref]?.files = .loaded(list.files)
            if let selected = rail.reviews[t.ref]?.selected {
                if let still = list.files.first(where: { $0.path == selected.path && $0.staged == selected.staged })
                    ?? list.files.first(where: { $0.path == selected.path }) {
                    await selectReviewFile(t, still)
                } else {
                    rail.reviews[t.ref]?.selected = nil
                    rail.reviews[t.ref]?.diff = nil
                }
            }
            await refreshShipInfo(t)
        } catch {
            guard rail.reviews[t.ref] != nil else { return }
            rail.reviews[t.ref]?.files = .failed(error.hermesMessage)
        }
    }

    func setReviewScope(_ t: SessionTarget, _ scope: ReviewScope) async {
        var pane = rail.reviews[t.ref] ?? ReviewPane()
        guard pane.scope != scope || pane.files.value == nil else { return }
        pane.scope = scope
        pane.selected = nil
        pane.diff = nil
        pane.files = .loading
        rail.reviews[t.ref] = pane
        await refreshReview(t)
    }

    func selectReviewFile(_ t: SessionTarget, _ file: ReviewFile) async {
        guard let repo = rail.reviews[t.ref]?.repo, let scope = rail.reviews[t.ref]?.scope else { return }
        // The file shown, read again (a refresh after the agent wrote): its lines stay until the
        // new ones come, so an open diff does not blink.
        let shown = rail.reviews[t.ref]?.selected
        let rereading = shown?.path == file.path && shown?.staged == file.staged && rail.reviews[t.ref]?.diff?.value != nil
        rail.reviews[t.ref]?.selected = file
        if !rereading { rail.reviews[t.ref]?.diff = .loading }
        let result: LoadState<[DiffLine]>
        do {
            let text = try await client.gitReviewDiff(gatewayId: t.ref.gatewayId, profile: t.profile, repo: repo, file: file.path,
                                                      scope: scope.rawValue, staged: file.staged)
            result = .loaded(parseUnifiedDiff(diff: text))
        } catch {
            result = .failed(error.hermesMessage)
        }
        guard rail.reviews[t.ref]?.selected?.path == file.path, rail.reviews[t.ref]?.selected?.staged == file.staged else { return }
        rail.reviews[t.ref]?.diff = result
    }

    /// Ask before a git write (desktop: stage / unstage / revert in the Review pane; revert always
    /// confirms there, and here every write does).
    func requestGitWrite(_ t: SessionTarget, _ action: GitWrite, file: String?) {
        guard let pane = rail.reviews[t.ref], pane.allowsWrites, let repo = pane.repo else { return }
        switch action {
        case .stage: requestConfirmation(.gitStage(t, repo: repo, file: file))
        case .unstage: requestConfirmation(.gitUnstage(t, repo: repo, file: file))
        case .revert: requestConfirmation(.gitRevert(t, repo: repo, file: file))
        }
    }

    func runGitWrite(_ t: SessionTarget, repo: String, file: String?, action: GitWrite) async {
        let g = t.ref.gatewayId
        do {
            switch action {
            case .stage: try await client.gitStage(gatewayId: g, profile: t.profile, repo: repo, file: file)
            case .unstage: try await client.gitUnstage(gatewayId: g, profile: t.profile, repo: repo, file: file)
            case .revert: try await client.gitRevert(gatewayId: g, profile: t.profile, repo: repo, file: file)
            }
            let what = file.map { "“\($0)”" } ?? "all changes"
            lastNotice = switch action {
            case .stage: "Staged \(what)."
            case .unstage: "Unstaged \(what)."
            case .revert: "Discarded \(what)."
            }
        } catch {
            lastError = error.hermesMessage
        }
        await refreshReview(t)
    }

    func refreshShipInfo(_ t: SessionTarget) async {
        guard isOpen(t.ref), isConnected(t.ref.gatewayId),
              let pane = rail.reviews[t.ref], pane.isRepo, let repo = pane.repo else { return }
        if pane.shipInfo?.value == nil {
            rail.reviews[t.ref]?.shipInfo = .loading
        }
        do {
            let info = try await client.gitShipInfo(gatewayId: t.ref.gatewayId, profile: t.profile, repo: repo)
            guard isOpen(t.ref), rail.reviews[t.ref]?.repo == repo else { return }
            rail.reviews[t.ref]?.shipInfo = .loaded(info)
        } catch {
            guard isOpen(t.ref), rail.reviews[t.ref]?.repo == repo else { return }
            rail.reviews[t.ref]?.shipInfo = .failed(error.hermesMessage)
        }
    }

    func loadCommitContext(_ t: SessionTarget) async {
        guard isOpen(t.ref), isConnected(t.ref.gatewayId),
              let pane = rail.reviews[t.ref], pane.isRepo, let repo = pane.repo else { return }
        rail.reviews[t.ref]?.commitContext = .loading
        do {
            let ctx = try await client.gitCommitContext(gatewayId: t.ref.gatewayId, profile: t.profile, repo: repo)
            guard isOpen(t.ref), rail.reviews[t.ref]?.repo == repo else { return }
            rail.reviews[t.ref]?.commitContext = .loaded(ctx)
        } catch {
            guard isOpen(t.ref), rail.reviews[t.ref]?.repo == repo else { return }
            rail.reviews[t.ref]?.commitContext = .failed(error.hermesMessage)
        }
    }

    func requestGitCommit(_ t: SessionTarget, message: String, push: Bool) {
        let trimmed = message.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            lastError = "Commit message cannot be empty."
            return
        }
        guard isConnected(t.ref.gatewayId), let pane = rail.reviews[t.ref], pane.isRepo, let repo = pane.repo else { return }
        rail.reviews[t.ref]?.commitDraft = trimmed
        requestConfirmation(.gitCommit(t, repo: repo, message: trimmed, push: push))
    }

    func requestGitPush(_ t: SessionTarget) {
        guard isConnected(t.ref.gatewayId), let pane = rail.reviews[t.ref], pane.isRepo, let repo = pane.repo else { return }
        requestConfirmation(.gitPush(t, repo: repo, branch: pane.status?.branch))
    }

    func requestGitCreatePr(_ t: SessionTarget) {
        guard isConnected(t.ref.gatewayId), let pane = rail.reviews[t.ref], pane.isRepo, let repo = pane.repo else { return }
        requestConfirmation(.gitCreatePr(t, repo: repo, branch: pane.status?.branch))
    }

    func runGitCommit(_ t: SessionTarget, repo: String, message: String, push: Bool) async {
        guard isConnected(t.ref.gatewayId) else {
            lastError = "Not connected to the gateway."
            return
        }
        rail.reviews[t.ref]?.shipping = true
        defer { rail.reviews[t.ref]?.shipping = false }
        do {
            try await client.gitCommit(gatewayId: t.ref.gatewayId, profile: t.profile, repo: repo, message: message, push: push)
            rail.reviews[t.ref]?.commitDraft = ""
            rail.reviews[t.ref]?.commitContext = nil
            lastNotice = push ? "Committed and pushed changes." : "Committed changes."
        } catch {
            lastError = error.hermesMessage
        }
        await refreshReview(t)
    }

    func runGitPush(_ t: SessionTarget, repo: String) async {
        guard isConnected(t.ref.gatewayId) else {
            lastError = "Not connected to the gateway."
            return
        }
        rail.reviews[t.ref]?.shipping = true
        defer { rail.reviews[t.ref]?.shipping = false }
        do {
            try await client.gitPush(gatewayId: t.ref.gatewayId, profile: t.profile, repo: repo)
            lastNotice = "Pushed commits to remote."
        } catch {
            lastError = error.hermesMessage
        }
        await refreshReview(t)
    }

    func runGitCreatePr(_ t: SessionTarget, repo: String) async {
        guard isConnected(t.ref.gatewayId) else {
            lastError = "Not connected to the gateway."
            return
        }
        rail.reviews[t.ref]?.shipping = true
        defer { rail.reviews[t.ref]?.shipping = false }
        do {
            let url = try await client.gitCreatePr(gatewayId: t.ref.gatewayId, profile: t.profile, repo: repo)
            lastNotice = url.isEmpty ? "Pull request created." : "Created PR: \(url)"
        } catch {
            lastError = error.hermesMessage
        }
        await refreshReview(t)
    }

    // MARK: - Agents & processes

    func refreshActivity(_ t: SessionTarget) async {
        await refreshSubagents(t)
        await refreshProcesses(t)
    }

    /// The session still has a tab (its rail state may be written).
    func isOpen(_ ref: SessionRef) -> Bool {
        sessions[ref] != nil
    }

    /// The session's Agents & Processes pane, created only for an open session; its id lets an
    /// answer that comes back after a close (and maybe a reopen) be dropped.
    private func activityPaneId(_ ref: SessionRef) -> UUID? {
        guard isOpen(ref) else { return nil }
        if rail.activity[ref] == nil { rail.activity[ref] = ActivityPane() }
        return rail.activity[ref]?.id
    }

    private func activityStillCurrent(_ ref: SessionRef, _ id: UUID) -> Bool {
        isOpen(ref) && rail.activity[ref]?.id == id
    }

    func refreshSubagents(_ t: SessionTarget) async {
        guard let id = activityPaneId(t.ref) else { return }
        if rail.activity[t.ref]?.roster?.value == nil { rail.activity[t.ref]?.roster = .loading }
        do {
            let roster = try await client.subagentList(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile)
            guard activityStillCurrent(t.ref, id) else { return }
            rail.activity[t.ref]?.reconcile(roster)
            rail.activity[t.ref]?.roster = .loaded(true)
        } catch {
            guard activityStillCurrent(t.ref, id) else { return }
            rail.activity[t.ref]?.roster = .failed(error.hermesMessage)
        }
    }

    func refreshProcesses(_ t: SessionTarget) async {
        guard let id = activityPaneId(t.ref) else { return }
        if rail.activity[t.ref]?.processes?.value == nil { rail.activity[t.ref]?.processes = .loading }
        do {
            let rows = try await client.processList(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile)
            guard activityStillCurrent(t.ref, id) else { return }
            var pane = rail.activity[t.ref] ?? ActivityPane()
            pane.processes = .loaded(rows)
            pane.terminalStreams.seedProcesses(rows)
            rail.activity[t.ref] = pane
        } catch {
            guard activityStillCurrent(t.ref, id) else { return }
            rail.activity[t.ref]?.processes = .failed(error.hermesMessage)
        }
    }

    /// Global cross-session roster (`subagent.roster`, `tui_gateway/methods_subagents.py`).
    func refreshGlobalAgentRoster(gatewayId: String, profile: String? = nil) async {
        guard isConnected(gatewayId) else { return }
        if rail.globalAgents[gatewayId]?.value == nil { rail.globalAgents[gatewayId] = .loading }
        do {
            let rows = try await client.subagentGlobalRoster(gatewayId: gatewayId, profile: profile)
            guard isConnected(gatewayId) else { return }
            rail.globalAgents[gatewayId] = .loaded(rows)
        } catch {
            guard isConnected(gatewayId) else { return }
            rail.globalAgents[gatewayId] = .failed(error.hermesMessage)
        }
    }

    /// Jump to or open a session named in the cross-session global roster.
    func openGlobalRosterSession(gatewayId: String, sessionId: String, fallbackProfile: String) {
        var resolvedProfile = fallbackProfile
        var resolvedTitle: String?
        for group in sidebar[gatewayId] ?? [] {
            if let match = group.sessions.first(where: { $0.sessionId == sessionId }) {
                resolvedProfile = group.profile.name
                resolvedTitle = match.title
                break
            }
        }
        openSession(gatewayId: gatewayId, sessionId: sessionId, profile: resolvedProfile, title: resolvedTitle)
    }

    /// Desktop polls the roster and the processes every 5 s while they are on screen
    /// (`use-subagent-snapshot.ts`, `composer-status.ts`); the pane's view runs this loop.
    func pollActivity(_ t: SessionTarget, every interval: Duration = .seconds(5)) async {
        while !Task.isCancelled {
            try? await Task.sleep(for: interval)
            guard !Task.isCancelled else { return }
            guard isRailVisible, railPane == .activity, railTarget?.ref == t.ref, isConnected(t.ref.gatewayId) else { continue }
            await refreshActivity(t)
        }
    }

    func loadSubagentTail(_ t: SessionTarget, subagentId: String) async {
        guard let id = activityPaneId(t.ref) else { return }
        if rail.activity[t.ref]?.tails[subagentId]?.value == nil { rail.activity[t.ref]?.tails[subagentId] = .loading }
        let result: LoadState<SubagentTail>
        do {
            result = .loaded(try await client.subagentTail(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, subagentId: subagentId))
        } catch {
            result = .failed(error.hermesMessage)
        }
        guard activityStillCurrent(t.ref, id) else { return }
        rail.activity[t.ref]?.tails[subagentId] = result
    }

    /// Steer one child; `true` when the owner queued it.
    @discardableResult
    func steerSubagent(_ t: SessionTarget, subagentId: String, text: String) async -> Bool {
        do {
            let status = try await client.subagentSteer(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile,
                                                        subagentId: subagentId, text: text)
            let queued = status == "queued"
            lastNotice = queued ? "Steer queued for the subagent (it reads it after its current tool)." : "The subagent no longer takes steers."
            return queued
        } catch {
            lastError = error.hermesMessage
            return false
        }
    }

    func requestKill(_ t: SessionTarget, process: GatewayProcess) {
        requestConfirmation(.killProcess(t, processId: process.processId, command: process.command))
    }

    func requestStopAll(_ t: SessionTarget) {
        let running = rail.activity[t.ref]?.processes?.value?.filter { $0.status == "running" }.count ?? 0
        requestConfirmation(.stopAllProcesses(t, running: max(running, 1)))
    }

    func requestInterrupt(_ t: SessionTarget, subagent: SubagentRow) {
        requestConfirmation(.interruptSubagent(t, subagentId: subagent.id, goal: subagent.goal))
    }

    func killProcess(_ t: SessionTarget, processId: String) async {
        do {
            let outcome = try await client.processKill(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, processId: processId)
            switch outcome.status {
            case "killed": lastNotice = "Process killed."
            case "already_exited": lastNotice = "The process had already exited."
            default: lastError = "The process could not be killed: \(outcome.error ?? outcome.status)."
            }
        } catch HermesError.Refused(let reason, _) where reason == "process_not_found" {
            lastError = "This session no longer owns that process."
        } catch {
            lastError = error.hermesMessage
        }
        await refreshProcesses(t)
    }

    func stopAllProcesses(_ t: SessionTarget) async {
        do {
            let outcome = try await client.processStopAll(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile)
            var parts = ["Stopped \(outcome.killed) process\(outcome.killed == 1 ? "" : "es")"]
            if outcome.delegations > 0 { parts.append("interrupted \(outcome.delegations) background delegation\(outcome.delegations == 1 ? "" : "s")") }
            lastNotice = parts.joined(separator: " and ") + "."
        } catch {
            lastError = error.hermesMessage
        }
        await refreshProcesses(t)
    }

    func interruptSubagent(_ t: SessionTarget, subagentId: String) async {
        do {
            let found = try await client.subagentInterrupt(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, subagentId: subagentId)
            if found, let i = rail.activity[t.ref]?.subagents.firstIndex(where: { $0.id == subagentId }) {
                rail.activity[t.ref]?.subagents[i].status = "interrupted"
                rail.activity[t.ref]?.subagents[i].currentTool = nil
            }
            lastNotice = found ? "Subagent stopped." : "The subagent had already finished."
        } catch {
            lastError = error.hermesMessage
        }
    }

    // MARK: - Checkpoints (rollback)

    func refreshCheckpoints(_ t: SessionTarget) async {
        guard isOpen(t.ref) else { return }
        var pane = rail.rollback[t.ref] ?? RollbackPane()
        if pane.listing.value == nil { pane.listing = .loading }
        rail.rollback[t.ref] = pane
        do {
            let listing = try await client.rollbackList(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile)
            guard rail.rollback[t.ref] != nil else { return }
            rail.rollback[t.ref]?.listing = .loaded(listing)
            if let selected = rail.rollback[t.ref]?.selected, !listing.checkpoints.contains(where: { $0.hash == selected }) {
                rail.rollback[t.ref]?.selected = nil
                rail.rollback[t.ref]?.diff = nil
            }
        } catch {
            guard rail.rollback[t.ref] != nil else { return }
            rail.rollback[t.ref]?.listing = .failed(error.hermesMessage)
        }
    }

    func selectCheckpoint(_ t: SessionTarget, hash: String) async {
        if rail.rollback[t.ref] == nil { rail.rollback[t.ref] = RollbackPane() }
        rail.rollback[t.ref]?.selected = hash
        rail.rollback[t.ref]?.diff = .loading
        rail.rollback[t.ref]?.stat = nil
        do {
            let diff = try await client.rollbackDiff(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, hash: hash)
            guard rail.rollback[t.ref]?.selected == hash else { return }
            rail.rollback[t.ref]?.diff = .loaded(parseUnifiedDiff(diff: diff.diff))
            rail.rollback[t.ref]?.stat = diff.stat
        } catch {
            guard rail.rollback[t.ref]?.selected == hash else { return }
            rail.rollback[t.ref]?.diff = .failed(error.hermesMessage)
        }
    }

    func requestRestore(_ t: SessionTarget, checkpoint: RollbackCheckpoint, file: String? = nil, all: Bool = false) {
        let label = checkpoint.message.isEmpty ? String(checkpoint.hash.prefix(8)) : checkpoint.message
        let file = file?.trimmingCharacters(in: .whitespaces)
        requestConfirmation(.rollbackRestore(t, hash: checkpoint.hash, label: label, file: file?.isEmpty == true ? nil : file, all: all))
    }

    /// `rollback.restore`. A whole-tree restore also rewound the newest turn on the owner, so the
    /// transcript is read again (desktop re-resumes too, `slash-desktop-commands.ts:332`).
    func restoreCheckpoint(_ t: SessionTarget, hash: String, file: String?, all: Bool) async {
        do {
            let outcome = try await client.rollbackRestore(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile,
                                                           hash: hash, filePath: file, all: all)
            guard outcome.success else {
                lastError = "The checkpoint was not restored: \(outcome.error ?? outcome.reason ?? "the gateway gave no reason")."
                return
            }
            var notice = "Restored \(file.map { "“\($0)”" } ?? "the files") to \(outcome.restoredTo ?? String(hash.prefix(8)))."
            if !outcome.skippedUserEdits.isEmpty { notice += " Kept your own edits to \(outcome.skippedUserEdits.count) file\(outcome.skippedUserEdits.count == 1 ? "" : "s")." }
            if let removed = outcome.historyRemoved, removed > 0 { notice += " The newest turn was removed from the conversation." }
            lastNotice = notice
            if (outcome.historyRemoved ?? 0) > 0 { await resync(t.ref) }
            if rail.reviews[t.ref] != nil { await refreshReview(t) }
        } catch HermesError.Refused(let reason, _) where reason == "session_busy" && file == nil {
            // The owner refuses a whole-tree restore mid-turn before touching disk
            // (`session_tui_ops.py:229`), but its transcript rewind can also be refused after the files
            // were restored (`:295-300`, then `_rewind_last_turn` `:361`). The reason is the same, so
            // say what may have happened and show the real state.
            lastError = "The gateway refused part of the restore because the session is busy. Files may have been restored; "
                + "the conversation was not rewound. Check Review before trying again."
            await resync(t.ref)
            if rail.reviews[t.ref] != nil { await refreshReview(t) }
        } catch {
            lastError = error.hermesMessage
        }
        await refreshCheckpoints(t)
    }

    // MARK: - Artifacts

    func refreshArtifacts(_ t: SessionTarget) async {
        guard isOpen(t.ref) else { return }
        if rail.artifacts[t.ref]?.value == nil { rail.artifacts[t.ref] = .loading }
        do {
            let scan = try await client.sessionArtifacts(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile)
            guard sessions[t.ref] != nil else { return }
            rail.artifacts[t.ref] = .loaded(scan)
        } catch {
            guard sessions[t.ref] != nil else { return }
            rail.artifacts[t.ref] = .failed(error.hermesMessage)
        }
    }

    /// The artifact's path on the gateway host (`file://` URLs decoded), or `nil` for a link.
    static func artifactPath(_ artifact: Artifact) -> String? {
        guard artifact.kind != .link, !artifact.value.hasPrefix("data:") else { return nil }
        if artifact.value.lowercased().hasPrefix("file:"), let url = URL(string: artifact.value) { return url.path }
        return artifact.value
    }

    /// Open an artifact: a file or image in the viewer (read through the gateway), a link in the
    /// Preview pane (a web link once the "Open Link?" popup says so, unless its site is trusted).
    func openArtifact(_ t: SessionTarget, _ artifact: Artifact) async {
        if let path = Self.artifactPath(artifact) {
            guard workspaceContains(root: "/", path: path) else {
                lastError = "“\(artifact.value)” is not an absolute path on the gateway host."
                return
            }
            await openFile(t, path: path, root: "/")
        } else if artifact.kind == .link {
            if artifactLinkAccess(t.ref, artifact) == .gatewayReserved {
                lastNotice = Self.reservedGatewayPortReason
                return
            }
            let value = artifact.value.trimmingCharacters(in: .whitespacesAndNewlines)
            if let url = URL(string: value), linkSite(url: value) != nil {
                openChatLink(url) { [weak self] _ in
                    self?.openPreview(t.ref, source: artifact.value, label: artifact.label, reveal: true)
                }
            } else {
                openPreview(t.ref, source: artifact.value, label: artifact.label, reveal: true)
            }
        }
    }

    /// Why a gateway's own API/dashboard address is never previewed.
    static let reservedGatewayPortReason = "This address is a Hermes gateway API/dashboard port and cannot be opened inside Preview."

    /// How an Artifacts list offers `artifact` for preview in `ref`'s chat (core
    /// `previewLinkAccess`): never for a gateway's own API/dashboard, flagged on a port a P2P
    /// gateway does not forward by default. `nil` for files, or when the gateway is gone. No
    /// discovered ports are passed: the core keeps them and exports no accessor (as in `openPreview`).
    func artifactLinkAccess(_ ref: SessionRef, _ artifact: Artifact) -> PreviewLinkAccess? {
        guard artifact.kind == .link, let gw = gateway(ref.gatewayId) else { return nil }
        let value = artifact.value.trimmingCharacters(in: .whitespacesAndNewlines)
        return previewLinkAccess(url: value, gateway: gw, allGateways: gateways, discoveredPorts: [])
    }

    /// The caption under an artifact link a P2P gateway does not forward by default.
    static func artifactCaption(_ access: PreviewLinkAccess?) -> String? {
        guard case .some(.p2pNotForwardedByDefault(_)) = access else { return nil }
        return "Not a default P2P port"
    }

    func insertArtifact(_ t: SessionTarget, _ artifact: Artifact) {
        if let path = Self.artifactPath(artifact) {
            insertReference(t, path: path, isDirectory: false)
        } else if let tabId = focusedTab?.ref == t.ref ? focusedTabId : tabs.first(where: { $0.ref == t.ref })?.id {
            appendToComposer(artifact.value, tabId: tabId)
        }
    }
}
