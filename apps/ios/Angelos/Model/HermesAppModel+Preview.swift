import Foundation
import HermesCore

/// Non-observed runtime bookkeeping for Preview bindings, stat watch, and in-flight generations.
@MainActor
final class PreviewTasks {
    struct TabKey: Hashable, Sendable { let ref: SessionRef; let tabId: PreviewTab.ID }
    struct StatKey: Hashable, Sendable { let ref: SessionRef; let tabId: PreviewTab.ID; let reloadToken: Int; let filePath: String }
    final class WeakServerBox { weak var server: PreviewFileServer?; init(_ s: PreviewFileServer) { server = s } }

    var fileBindings: [String: PreviewFileBinding] = [:]
    var activeServers: [String: WeakServerBox] = [:]
    /// Sleep-loop timer only (never wraps a binding call directly, so `.cancel()` is safe, D2).
    var statPollTask: Task<Void, Never>?
    var statPollOwner: TabKey?
    var statGeneration: UInt64 = 0, nextRequestGeneration: UInt64 = 0
    var activeStatTarget: StatKey?
    var forwardGenerations: [TabKey: UInt64] = [:], sourceGenerations: [TabKey: UInt64] = [:]
    var projectLoadsInFlight: Set<ProfileScope> = []
    var statPollBaseMs: UInt64 = PreviewTabWatch.baseIntervalMs, statPollMaxMs: UInt64 = PreviewTabWatch.maxIntervalMs
}

extension HermesAppModel {
    // MARK: - Binding, Visibility & Reveal Gating (D3, D5)

    func previewFileBinding(token: String) -> PreviewFileBinding? { previewTasks.fileBindings[token] }
    func registerPreviewServer(_ server: PreviewFileServer) { previewTasks.activeServers[server.token] = .init(server) }
    func unregisterPreviewServer(_ server: PreviewFileServer) {
        if previewTasks.activeServers[server.token]?.server === server { previewTasks.activeServers[server.token] = nil }
    }

    func readPreviewFile(binding: PreviewFileBinding, hostPath: String) async throws -> FsImage {
        guard !isShutDown else { throw HermesError.Unavailable(message: "App is shutting down.") }
        guard !isGatewayPaused(binding.ref.gatewayId) else { throw HermesError.Unavailable(message: "Gateway is paused.") }
        guard isConnected(binding.ref.gatewayId) else { throw HermesError.Unavailable(message: "Not connected to the gateway.") }
        return try await client.fsReadFile(gatewayId: binding.ref.gatewayId, profile: binding.profile,
                                           sessionId: binding.ref.sessionId, root: binding.root.confinePath, path: hostPath)
    }

    func isGatewayLiveForPreview(_ gatewayId: String) -> Bool {
        !isShutDown
            && isConnected(gatewayId)
            && !isGatewayPaused(gatewayId)
            && !(gateway(gatewayId)?.isP2P == true && isP2pSuspended)
    }

    private func orderedWindows() -> [String] {
        windowActivationOrder.reversed() + windowChats.keys.filter { !windowActivationOrder.contains($0) }
    }

    private func previewRef(inWindow win: String) -> SessionRef? {
        guard let tabId = windowChats[win]?.workspaceOnScreen,
              !isScreenCoverRequested(inWindow: win), !isScreenCoverVisible(inWindow: win),
              let target = workspaceTarget(tabId), shownWorkspacePane(target) == .preview else { return nil }
        return target.ref
    }

    func visiblePreviewSession() -> SessionRef? {
        guard !isShutDown, isAppActive else { return nil }
        if followsNavigation {
            guard presentedSecureInput == nil else { return nil }
            return orderedWindows().compactMap(previewRef(inWindow:)).first
        }
        return (isRailVisible && railPane == .preview) ? focusedTab?.ref : nil
    }

    func isPreviewVisible(for ref: SessionRef) -> Bool {
        guard !isShutDown, isAppActive else { return false }
        if followsNavigation {
            return presentedSecureInput == nil && windowChats.keys.contains { previewRef(inWindow: $0) == ref }
        }
        return isRailVisible && railPane == .preview && focusedTab?.ref == ref
    }

    func canRevealPreview(for ref: SessionRef, fromAgent: Bool) -> Bool {
        guard !isShutDown, isAppActive, presentedSecureInput == nil, onScreenSecureInput == nil, sshPrompts.isEmpty else { return false }
        guard fromAgent else { return true }
        guard (sessionMarks[ref]?.pendingRequests ?? 0) == 0, (sessions[ref]?.pendingRequestCount ?? 0) == 0 else { return false }
        return followsNavigation ? (isOnScreen(ref) || isWorkspaceOnScreen(ref)) : (focusedTab?.ref == ref)
    }

    func canClosePreviewFromAgent(_ ref: SessionRef) -> Bool {
        followsNavigation ? (isOnScreen(ref) || isWorkspaceOnScreen(ref)) : (selectedTab?.ref == ref || splitTab?.ref == ref)
    }

    private func revealPreview(for ref: SessionRef) {
        guard !isShutDown, presentedSecureInput == nil, onScreenSecureInput == nil, sshPrompts.isEmpty else {
            syncPreviewActivity(reconcileNow: true); return
        }
        guard followsNavigation else { setRailPane(.preview); return }
        showWorkspacePane(.preview)
        var hostWin: String?, targetTabId: ChatTab.ID?
        for win in orderedWindows() {
            guard let c = windowChats[win] else { continue }
            if let id = c.workspaceOnScreen, tab(id)?.ref == ref { hostWin = win; targetTabId = id; break }
            if let id = c.onScreen, tab(id)?.ref == ref { hostWin = win; targetTabId = id; break }
        }
        if let tabId = targetTabId ?? tabs.first(where: { $0.ref == ref })?.id {
            workspaceToShow = PreviewRevealRequest(tabId: tabId, window: hostWin ?? windowActivationOrder.last)
        }
        syncPreviewActivity(reconcileNow: true)
    }

    // MARK: - Root Selection & Reconciliation (D6)

    private func previewProfile(for ref: SessionRef) -> String {
        sessions[ref]?.profile ?? tabs.first(where: { $0.ref == ref })?.profile ?? Self.defaultProfile
    }

    func profileHomesFor(gatewayId: String) -> [String] {
        var homes: [String] = [], seen = Set<String>()
        for p in profiles(for: gatewayId) + (bots.rosters[gatewayId]?.value ?? []) {
            if let path = p.path?.trimmingCharacters(in: .whitespacesAndNewlines), !path.isEmpty, seen.insert(path).inserted {
                homes.append(path)
            }
        }
        return homes
    }

    func chooseTabFileRoot(_ ref: SessionRef, filePath: String) -> PreviewRoot? {
        let scope = ProfileScope(gatewayId: ref.gatewayId, profile: previewProfile(for: ref))
        let cwd = sessions[ref]?.info.cwd, homes = profileHomesFor(gatewayId: ref.gatewayId)
        let folders: [String]
        if let target = railTarget(for: ref), let project = workspaceProject(target) {
            folders = project.folders
        } else {
            let nodes = projectTrees[scope]?.value?.projects ?? [], stored = storedProjects[scope]?.value ?? []
            let first = selectPreviewProjectFolders(nodes: nodes, stored: stored, sessionId: ref.sessionId, cwd: cwd, profileHomes: homes)
            if first.isEmpty, let storedId = sessions[ref]?.storedSessionId, storedId != ref.sessionId {
                folders = selectPreviewProjectFolders(nodes: nodes, stored: stored, sessionId: storedId, cwd: cwd, profileHomes: homes)
            } else { folders = first }
        }
        return choosePreviewFileRoot(filePath: filePath, projectFolders: folders, profileHomes: homes)
    }

    private func ensureProjectsLoadedForPreview(_ scope: ProfileScope) {
        guard isGatewayLiveForPreview(scope.gatewayId),
              projectTrees[scope]?.value == nil || storedProjects[scope]?.value == nil,
              previewTasks.projectLoadsInFlight.insert(scope).inserted else { return }
        let lifecycle = lifecycleGeneration
        Task { [weak self] in
            defer { self?.previewTasks.projectLoadsInFlight.remove(scope) }
            guard let self, self.isLifecycleActive(lifecycle) else { return }
            await self.refreshProjectTree(scope)
        }
    }

    private func resetFileTab(_ tab: inout PreviewTab, root: PreviewRoot?, clearRestRefusal: Bool) {
        tab.fileRoot = root; tab.page = tab.usesWebView ? .loading : nil
        tab.watch = PreviewTabWatch(backoffMs: previewTasks.statPollBaseMs)
        tab.reloadToken += 1; tab.crashed = false; tab.loadError = nil
        if clearRestRefusal { tab.restRefused = false }
    }

    func reconcilePreviewRoots(_ scope: ProfileScope) {
        var affectedVisible = false
        for ref in Array(rail.previews.keys) where ref.gatewayId == scope.gatewayId && previewProfile(for: ref) == scope.profile {
            guard var pane = rail.previews[ref] else { continue }
            var changed = Set<PreviewTab.ID>()
            for i in pane.tabs.indices {
                guard case .file(let path) = pane.tabs[i].target,
                      let next = chooseTabFileRoot(ref, filePath: path), next != pane.tabs[i].fileRoot else { continue }
                let id = pane.tabs[i].id; changed.insert(id)
                closeFileBindings { $0.ref == ref && $0.tabId == id }
                if let token = pane.tabs[i].fileToken { previewTasks.activeServers.removeValue(forKey: token)?.server?.close() }
                previewTasks.sourceGenerations[.init(ref: ref, tabId: id)] = nil
                resetFileTab(&pane.tabs[i], root: next, clearRestRefusal: false); pane.files[id] = nil
            }
            if !changed.isEmpty {
                rail.previews[ref] = pane
                if isPreviewVisible(for: ref), let sid = pane.selected?.id, changed.contains(sid) { affectedVisible = true }
            }
        }
        if affectedVisible { stopPreviewStatWork(); syncPreviewActivity() }
    }

    // MARK: - Open, Reload, Select, Close & Mode

    func openMarkdownPreviewAddress(_ ref: SessionRef, raw: String) {
        guard let gw = gateway(ref.gatewayId) else { return }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        let resolved = resolvePreviewTarget(raw: trimmed, cwd: sessions[ref]?.info.cwd, gateway: gw)
        let untrusted: URL? = switch resolved {
        case .web(let u, _, _), .external(let u, _): MarkdownLinks.safeURL(from: u).flatMap { MarkdownLinks.isLoopbackWebURL($0) ? nil : $0 }
        default: nil
        }
        if let safe = untrusted {
            openChatLink(safe) { [weak self] _ in self?.openPreview(ref, source: raw, reveal: true, provenance: .address) }
        } else {
            openPreview(ref, source: raw, reveal: true, provenance: .address)
        }
    }

    func openPreview(_ ref: SessionRef, source: String, label: String = "", reveal: Bool, provenance: PreviewProvenance = .address) {
        guard let gw = gateway(ref.gatewayId) else { return }
        let trimmed = source.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        let cwd = sessions[ref]?.info.cwd
        var target: PreviewTarget = provenance == .file
            ? resolvePreviewFileTarget(raw: trimmed, cwd: cwd) : resolvePreviewTarget(raw: trimmed, cwd: cwd, gateway: gw)
        if case .web(let url, _, _) = target, isReservedGatewayWebUrl(url: url, gateways: gateways, discovered: []) {
            target = .unsupported(target: url, reason: Self.reservedGatewayPortReason)
        }
        let dedupeKey: String = switch target {
        case .file(let path): "file:\(path)"
        case .web(let url, _, _): "web:\(url.trimmingCharacters(in: CharacterSet(charactersIn: "/")))"
        default: "msg:\(trimmed)"
        }
        var pane = rail.previews[ref] ?? PreviewPane()
        if let idx = pane.tabs.firstIndex(where: { $0.dedupeKey == dedupeKey || $0.source == trimmed }) {
            let existing = pane.tabs[idx]
            if case .file(let path) = existing.target, let updated = chooseTabFileRoot(ref, filePath: path), updated != existing.fileRoot {
                closeFileBindings { $0.ref == ref && $0.tabId == existing.id }
                if let token = existing.fileToken { previewTasks.activeServers.removeValue(forKey: token)?.server?.close() }
                previewTasks.sourceGenerations[.init(ref: ref, tabId: existing.id)] = nil
                resetFileTab(&pane.tabs[idx], root: updated, clearRestRefusal: true); pane.files[existing.id] = nil
            }
            pane.selectedId = existing.id; rail.previews[ref] = pane
            if reveal { revealPreview(for: ref) } else { syncPreviewActivity(reconcileNow: true) }
            return
        }
        let tab = buildPreviewTab(ref: ref, source: trimmed, dedupeKey: dedupeKey, label: label, target: target)
        changingPreviewTabs(gatewayId: ref.gatewayId) {
            var cur = rail.previews[ref] ?? PreviewPane(); cur.tabs.append(tab)
            while cur.tabs.count > PreviewPane.maxTabs {
                let evicted = cur.tabs.removeFirst(); dropTabState(ref: ref, id: evicted.id); cur.files[evicted.id] = nil
            }
            cur.selectedId = tab.id; rail.previews[ref] = cur
        }
        if reveal { revealPreview(for: ref) } else { syncPreviewActivity() }
    }

    private func buildPreviewTab(ref: SessionRef, source: String, dedupeKey: String, label: String, target: PreviewTarget) -> PreviewTab {
        switch target {
        case .file(let path):
            guard let root = chooseTabFileRoot(ref, filePath: path) else {
                return PreviewTab(source: source, dedupeKey: "msg:\(source)", label: label,
                                  target: .unsupported(target: source, reason: "This path cannot be opened in Preview."))
            }
            let token = UUID().uuidString.lowercased(), kind = classifyFilePreview(path: path)
            let mode: PreviewMode = (kind == .sourceOnly) ? .source : .preview
            return PreviewTab(source: source, dedupeKey: dedupeKey, label: label, target: target,
                              page: mode == .preview && kind != .markdown ? .loading : nil, origin: previewFileOrigin(token: token, mode: .customScheme),
                              fileToken: token, fileRoot: root, fileKind: kind, mode: mode,
                              watch: PreviewTabWatch(backoffMs: previewTasks.statPollBaseMs))
        case .web(let url, let origin, let port):
            return PreviewTab(source: source, dedupeKey: dedupeKey, label: label, target: target,
                              page: port == nil ? .loaded(url) : .loading, origin: port == nil ? origin : nil, currentUrl: url)
        case .unreachable, .external, .unsupported:
            return PreviewTab(source: source, dedupeKey: dedupeKey, label: label, target: target)
        }
    }

    func setPreviewMode(_ ref: SessionRef, id: PreviewTab.ID, mode: PreviewMode) {
        guard var pane = rail.previews[ref], let idx = pane.tabs.firstIndex(where: { $0.id == id }),
              pane.tabs[idx].canToggleSource, pane.tabs[idx].mode != mode,
              let root = pane.tabs[idx].fileRoot, case .file(let path) = pane.tabs[idx].target else { return }
        if pane.tabs[idx].fileKind == .markdown {
            pane.tabs[idx].mode = mode
            rail.previews[ref] = pane
            return
        }
        closeFileBindings { $0.ref == ref && $0.tabId == id }
        previewTasks.sourceGenerations[.init(ref: ref, tabId: id)] = nil
        pane.tabs[idx].mode = mode; pane.tabs[idx].crashed = false; pane.tabs[idx].loadError = nil
        if mode == .preview, let token = pane.tabs[idx].fileToken {
            pane.tabs[idx].page = previewFileEntryUrl(root: root, token: token, mode: .customScheme).map { .loaded($0) } ?? .loading
            pane.tabs[idx].reloadToken += 1
        } else { pane.files[id] = nil }
        rail.previews[ref] = pane
        if mode == .source, isGatewayLiveForPreview(ref.gatewayId), isPreviewVisible(for: ref) {
            launchLoadPreviewSource(ref: ref, tabId: id, root: root.confinePath, path: path)
        }
        syncPreviewActivity()
    }

    func reloadPreview(_ ref: SessionRef, id: PreviewTab.ID) {
        guard !isGatewayPaused(ref.gatewayId), var pane = rail.previews[ref],
              let idx = pane.tabs.firstIndex(where: { $0.id == id }) else { return }
        closeFileBindings { $0.ref == ref && $0.tabId == id }
        previewTasks.sourceGenerations[.init(ref: ref, tabId: id)] = nil
        switch pane.tabs[idx].target {
        case .web(let url, _, let port):
            pane.tabs[idx].reloadToken += 1; pane.tabs[idx].crashed = false; pane.tabs[idx].loadError = nil
            if let port {
                previewTasks.forwardGenerations[.init(ref: ref, tabId: id)] = nil
                pane.tabs[idx].page = .loading; pane.tabs[idx].origin = nil; rail.previews[ref] = pane
                if isGatewayLiveForPreview(ref.gatewayId) && isPreviewVisible(for: ref) {
                    launchForwardPreview(ref: ref, tabId: id, url: url, port: port)
                }
            } else { rail.previews[ref] = pane }
        case .file(let path):
            stopPreviewStatWork()
            resetFileTab(&pane.tabs[idx], root: chooseTabFileRoot(ref, filePath: path) ?? pane.tabs[idx].fileRoot, clearRestRefusal: true)
            pane.files[id] = nil; rail.previews[ref] = pane; syncPreviewActivity()
        case .unreachable, .external, .unsupported: break
        }
    }

    func selectPreviewTab(_ ref: SessionRef, id: PreviewTab.ID) {
        rail.previews[ref]?.selectedId = id; stopPreviewStatWork(); syncPreviewActivity(reconcileNow: true)
    }

    func closePreviewTab(_ ref: SessionRef, id: PreviewTab.ID) {
        dropTabState(ref: ref, id: id)
        changingPreviewTabs(gatewayId: ref.gatewayId) {
            guard var pane = rail.previews[ref] else { return }
            pane.tabs.removeAll { $0.id == id }; pane.files[id] = nil
            if pane.selectedId == id { pane.selectedId = pane.tabs.last?.id }
            rail.previews[ref] = pane
        }
        stopPreviewStatWork(); syncPreviewActivity(reconcileNow: true)
    }

    func closePreviews(_ ref: SessionRef, matching url: String) {
        guard var pane = rail.previews[ref] else { return }
        let slash = CharacterSet(charactersIn: "/")
        let gone = Set(pane.tabs.filter { tab in
            if url.isEmpty || tab.source == url { return true }
            switch tab.target {
            case .web(let p, _, _), .unreachable(let p, _), .external(let p, _):
                return p == url || p.trimmingCharacters(in: slash) == url.trimmingCharacters(in: slash)
            case .file(let path): return path == url
            case .unsupported: return false
            }
        }.map(\.id))
        guard !gone.isEmpty else { return }
        for id in gone { dropTabState(ref: ref, id: id); pane.files[id] = nil }
        pane.tabs.removeAll { gone.contains($0.id) }
        if let selected = pane.selectedId, gone.contains(selected) { pane.selectedId = pane.tabs.last?.id }
        changingPreviewTabs(gatewayId: ref.gatewayId) { rail.previews[ref] = pane }
        stopPreviewStatWork(); syncPreviewActivity(reconcileNow: true)
    }

    // MARK: - WebView Callbacks (D4, D6, D8)

    func onPreviewCrashed(_ ref: SessionRef, id: PreviewTab.ID) {
        closeFileBindings { $0.ref == ref && $0.tabId == id }; stopPreviewStatWork()
        updatePreviewTab(ref, id) { $0.crashed = true }
    }

    func onPreviewLoadError(_ ref: SessionRef, id: PreviewTab.ID, isEntry: Bool, isRestRefusal: Bool, message: String) {
        guard isEntry || isRestRefusal || message.contains("16 MB") || message.contains("32 MB") else { return }
        if isRestRefusal { closeFileBindings { $0.ref == ref && $0.tabId == id }; stopPreviewStatWork() }
        updatePreviewTab(ref, id) { $0.loadError = message; if isRestRefusal { $0.restRefused = true } }
    }

    func onPreviewPageFinished(_ ref: SessionRef, id: PreviewTab.ID, loadedUrl: String) {
        guard var pane = rail.previews[ref], let idx = pane.tabs.firstIndex(where: { $0.id == id }) else { return }
        switch pane.tabs[idx].target {
        case .web(_, let logicalOrigin, let forwardPort):
            if loadedUrl.hasPrefix("http://") || loadedUrl.hasPrefix("https://") {
                let displayUrl: String
                if forwardPort != nil {
                    guard let localOrigin = pane.tabs[idx].origin, loadedUrl.hasPrefix(localOrigin) else { return }
                    let rest = loadedUrl.dropFirst(localOrigin.count)
                    guard rest.isEmpty || rest.first == "/" || rest.first == "?" || rest.first == "#" else { return }
                    displayUrl = "\(logicalOrigin)\(rest)"
                } else {
                    displayUrl = loadedUrl
                }
                pane.tabs[idx].currentUrl = displayUrl; rail.previews[ref] = pane
            }
        case .file(let currentPath):
            guard let root = pane.tabs[idx].fileRoot, let token = pane.tabs[idx].fileToken,
                  let resolvedPath = previewFileRequestPath(root: root, token: token, mode: .customScheme, url: loadedUrl),
                  resolvedPath != currentPath else { return }
            let rel = previewFileRequestRelativePath(token: token, mode: .customScheme, url: loadedUrl)
            let nextRoot: PreviewRoot = if case .project(let dir, _) = root, let rel { .project(root: dir, relativePath: rel) } else { root }
            let nextKind = classifyFilePreview(path: resolvedPath)
            pane.tabs[idx].target = .file(path: resolvedPath); pane.tabs[idx].dedupeKey = "file:\(resolvedPath)"
            pane.tabs[idx].fileRoot = nextRoot; pane.tabs[idx].fileKind = nextKind
            if nextKind == .markdown {
                closeFileBindings { $0.ref == ref && $0.tabId == id }
                pane.tabs[idx].mode = .preview
                pane.tabs[idx].page = nil
                resetFileTab(&pane.tabs[idx], root: nextRoot, clearRestRefusal: true)
                pane.files[id] = nil
                rail.previews[ref] = pane
                if pane.selectedId == id && isPreviewVisible(for: ref) { syncPreviewActivity() }
                return
            }
            if nextKind == .binaryRenderable { pane.tabs[idx].mode = .preview }
            if let entry = previewFileEntryUrl(root: nextRoot, token: token, mode: .customScheme) { pane.tabs[idx].page = .loaded(entry) }
            pane.tabs[idx].watch = PreviewTabWatch(stamp: nil, needsBaseline: false, missedBaseline: false, backoffMs: previewTasks.statPollBaseMs)
            pane.tabs[idx].loadError = nil; pane.files[id] = nil; rail.previews[ref] = pane
            if let b = previewTasks.fileBindings[token], b.ref == ref, b.tabId == id {
                previewTasks.fileBindings[token] = PreviewFileBinding(
                    ref: b.ref, tabId: b.tabId, profile: b.profile, token: b.token,
                    root: nextRoot, entryPath: resolvedPath, reloadToken: b.reloadToken)
            }
            reconcilePreviewStat(ref)
        case .unreachable, .external, .unsupported: break
        }
    }

    // MARK: - Single Choke Point & Stat Watch (D3, D6)

    func syncPreviewActivity(reconcileNow: Bool = false) {
        guard let ref = visiblePreviewSession(), let tab = rail.previews[ref]?.selected, isGatewayLiveForPreview(ref.gatewayId) else {
            stopPreviewStatWork(); suspendFileBindings()
            previewTasks.forwardGenerations.removeAll(); dropSourceGenerations()
            return
        }
        let keep = PreviewTasks.TabKey(ref: ref, tabId: tab.id)
        suspendFileBindings { $0.ref != ref || $0.tabId != tab.id }
        previewTasks.forwardGenerations = previewTasks.forwardGenerations.filter { $0.key == keep }
        dropSourceGenerations { $0 != keep }

        switch tab.target {
        case .web(let url, _, let port):
            stopPreviewStatWork()
            guard let port, tab.page?.value == nil && tab.page?.error == nil, previewTasks.forwardGenerations[keep] == nil else { return }
            launchForwardPreview(ref: ref, tabId: tab.id, url: url, port: port)
        case .file(let path):
            guard let root = tab.fileRoot, let token = tab.fileToken else { return }
            let profile = previewProfile(for: ref)
            if root.isExactFile { ensureProjectsLoadedForPreview(ProfileScope(gatewayId: ref.gatewayId, profile: profile)) }
            if tab.usesWebView { ensureFileBinding(ref: ref, tab: tab, profile: profile, root: root, token: token, entryPath: path) }
            else { closeFileBindings { $0.ref == ref && $0.tabId == tab.id } }
            if tab.crashed || tab.restRefused { stopPreviewStatWork(); return }
            if (tab.watch ?? PreviewTabWatch(backoffMs: previewTasks.statPollBaseMs)).needsBaseline {
                dispatchPreviewStat(ref: ref, tabId: tab.id, reloadToken: tab.reloadToken, rootPath: root.confinePath, filePath: path, isBaseline: true)
                return
            }
            if tab.usesWebView, tab.page?.value == nil && tab.page?.error == nil,
               let entryUrl = previewFileEntryUrl(root: root, token: token, mode: .customScheme) {
                updatePreviewTab(ref, tab.id) { $0.page = .loaded(entryUrl) }
            } else if !tab.usesWebView, rail.previews[ref]?.files[tab.id] == nil, previewTasks.sourceGenerations[keep] == nil {
                launchLoadPreviewSource(ref: ref, tabId: tab.id, root: root.confinePath, path: path)
            }
            if reconcileNow {
                dispatchPreviewStat(ref: ref, tabId: tab.id, reloadToken: tab.reloadToken, rootPath: root.confinePath, filePath: path, isBaseline: false)
            }
            ensurePreviewStatPoller(ref: ref, tabId: tab.id)
        case .unreachable, .external, .unsupported: stopPreviewStatWork()
        }
    }

    func reconcilePreviewStat(_ ref: SessionRef) {
        guard isPreviewVisible(for: ref), isGatewayLiveForPreview(ref.gatewayId),
              let sel = rail.previews[ref]?.selected, case .file(let path) = sel.target,
              let root = sel.fileRoot, !sel.crashed, !sel.restRefused, sel.watch?.needsBaseline != true else { return }
        dispatchPreviewStat(ref: ref, tabId: sel.id, reloadToken: sel.reloadToken, rootPath: root.confinePath, filePath: path, isBaseline: false)
    }

    private func ensurePreviewStatPoller(ref: SessionRef, tabId: PreviewTab.ID) {
        let owner = PreviewTasks.TabKey(ref: ref, tabId: tabId)
        if previewTasks.statPollTask != nil && previewTasks.statPollOwner == owner { return }
        previewTasks.statPollTask?.cancel(); previewTasks.statPollOwner = owner
        let lifecycle = lifecycleGeneration
        previewTasks.statPollTask = Task { [weak self] in
            defer { if self?.previewTasks.statPollOwner == owner { self?.previewTasks.statPollOwner = nil; self?.previewTasks.statPollTask = nil } }
            while !Task.isCancelled {
                guard let self, self.isLifecycleActive(lifecycle), self.isPreviewVisible(for: ref),
                      self.isGatewayLiveForPreview(ref.gatewayId), let tab = self.rail.previews[ref]?.selected,
                      tab.id == tabId, tab.isFile, !tab.crashed, !tab.restRefused else { break }
                let base = max(1, self.previewTasks.statPollBaseMs)
                let delayMs = min(max(tab.watch?.backoffMs ?? base, base), max(base, self.previewTasks.statPollMaxMs))
                do { try await Task.sleep(for: .milliseconds(Int64(delayMs))) } catch { break }
                guard !Task.isCancelled, self.isLifecycleActive(lifecycle), self.isPreviewVisible(for: ref),
                      self.isGatewayLiveForPreview(ref.gatewayId), let latest = self.rail.previews[ref]?.selected,
                      latest.id == tabId, case .file(let path) = latest.target, let root = latest.fileRoot,
                      !latest.crashed, !latest.restRefused else { break }
                if latest.watch?.needsBaseline == true { continue }
                self.dispatchPreviewStat(ref: ref, tabId: tabId, reloadToken: latest.reloadToken, rootPath: root.confinePath, filePath: path, isBaseline: false)
            }
        }
    }

    private func dispatchPreviewStat(ref: SessionRef, tabId: PreviewTab.ID, reloadToken: Int, rootPath: String, filePath: String, isBaseline: Bool) {
        let reqKey = PreviewTasks.StatKey(ref: ref, tabId: tabId, reloadToken: reloadToken, filePath: filePath)
        if previewTasks.activeStatTarget == reqKey { return }
        previewTasks.activeStatTarget = reqKey; previewTasks.statGeneration &+= 1
        let gen = previewTasks.statGeneration, lifecycle = lifecycleGeneration, profile = previewProfile(for: ref), client = self.client
        // Unstructured Task: never `.cancel()` a binding call (D2).
        Task { [weak self] in
            let res: Result<FsStat, Error>
            do { res = .success(try await client.fsStat(gatewayId: ref.gatewayId, profile: profile, sessionId: ref.sessionId, root: rootPath, path: filePath)) }
            catch { res = .failure(error) }
            await MainActor.run {
                self?.finishPreviewStat(ref: ref, tabId: tabId, reloadToken: reloadToken, rootPath: rootPath, filePath: filePath,
                                        isBaseline: isBaseline, reqKey: reqKey, gen: gen, lifecycle: lifecycle, result: res)
            }
        }
    }

    private func finishPreviewStat(
        ref: SessionRef, tabId: PreviewTab.ID, reloadToken: Int, rootPath: String, filePath: String,
        isBaseline: Bool, reqKey: PreviewTasks.StatKey, gen: UInt64, lifecycle: UInt64, result: Result<FsStat, Error>
    ) {
        if previewTasks.activeStatTarget == reqKey { previewTasks.activeStatTarget = nil }
        guard isLifecycleActive(lifecycle), previewTasks.statGeneration == gen,
              isPreviewVisible(for: ref), isGatewayLiveForPreview(ref.gatewayId),
              let current = rail.previews[ref]?.tabs.first(where: { $0.id == tabId }),
              case .file(let currentPath) = current.target, current.reloadToken == reloadToken, currentPath == filePath else { return }
        let watch = current.watch ?? PreviewTabWatch(backoffMs: previewTasks.statPollBaseMs), profile = previewProfile(for: ref)

        func kickLoad(for tab: PreviewTab, root: PreviewRoot?, token: String?) {
            if tab.usesWebView, let root, let token {
                ensureFileBinding(ref: ref, tab: tab, profile: profile, root: root, token: token, entryPath: filePath)
            } else if let root, rail.previews[ref]?.files[tabId] == nil {
                launchLoadPreviewSource(ref: ref, tabId: tabId, root: root.confinePath, path: filePath)
            }
        }

        switch result {
        case .success(let stat):
            let decision = previewStatDecision(previousStamp: watch.stamp, missedBaseline: watch.missedBaseline, currentStamp: stat.stamp)
            let nextWatch = PreviewTabWatch(stamp: stat.stamp, needsBaseline: false, missedBaseline: false, backoffMs: previewTasks.statPollBaseMs)
            switch decision {
            case .unchanged:
                updatePreviewTab(ref, tabId) { $0.watch = nextWatch }
                if isBaseline { syncPreviewActivity() } else { ensurePreviewStatPoller(ref: ref, tabId: tabId) }
            case .baselineSet, .changed:
                guard let root = current.fileRoot, let token = current.fileToken else { return }
                let entryUrl = previewFileEntryUrl(root: root, token: token, mode: .customScheme)
                if decision == .changed {
                    closeFileBindings { $0.ref == ref && $0.tabId == tabId }
                    previewTasks.sourceGenerations[.init(ref: ref, tabId: tabId)] = nil
                }
                if var pane = rail.previews[ref], let idx = pane.tabs.firstIndex(where: { $0.id == tabId }) {
                    pane.tabs[idx].watch = nextWatch; pane.tabs[idx].loadError = nil
                    if decision == .changed { pane.tabs[idx].reloadToken += 1; pane.tabs[idx].crashed = false; pane.files[tabId] = nil }
                    if pane.tabs[idx].usesWebView, let entryUrl { pane.tabs[idx].page = .loaded(entryUrl) }
                    rail.previews[ref] = pane; kickLoad(for: pane.tabs[idx], root: root, token: token)
                }
                ensurePreviewStatPoller(ref: ref, tabId: tabId)
            }
        case .failure(let error):
            if PreviewFileServer.isRequireRestError(error) {
                let msg = error.hermesMessage; closeFileBindings { $0.ref == ref && $0.tabId == tabId }
                if var pane = rail.previews[ref], let idx = pane.tabs.firstIndex(where: { $0.id == tabId }) {
                    pane.tabs[idx].watch = PreviewTabWatch(stamp: watch.stamp, needsBaseline: false, missedBaseline: watch.missedBaseline, backoffMs: watch.backoffMs)
                    pane.tabs[idx].restRefused = true; pane.tabs[idx].loadError = msg
                    if pane.tabs[idx].usesWebView { pane.tabs[idx].page = .failed(msg) }
                    if !pane.tabs[idx].usesWebView {
                        var failed = OpenFile(ref: ref, profile: profile, root: rootPath, path: filePath)
                        failed.content = .failed(msg); pane.files[tabId] = failed
                    }
                    rail.previews[ref] = pane
                }
                stopPreviewStatWork(); return
            }
            let is404 = if case HermesError.Rpc(let code, _) = error { code == 404 } else { false }
            let maxMs = max(previewTasks.statPollBaseMs, previewTasks.statPollMaxMs)
            let doubled = watch.backoffMs.multipliedReportingOverflow(by: 2)
            let nextWatch = PreviewTabWatch(stamp: watch.stamp, needsBaseline: false,
                                            missedBaseline: watch.missedBaseline || watch.stamp == nil || is404,
                                            backoffMs: doubled.overflow ? maxMs : min(doubled.partialValue, maxMs))
            let entryUrl = current.fileRoot.flatMap { r in current.fileToken.flatMap { previewFileEntryUrl(root: r, token: $0, mode: .customScheme) } }
            updatePreviewTab(ref, tabId) { $0.watch = nextWatch; if isBaseline && $0.usesWebView, let entryUrl { $0.page = .loaded(entryUrl) } }
            if isBaseline, let updated = rail.previews[ref]?.tabs.first(where: { $0.id == tabId }) {
                kickLoad(for: updated, root: current.fileRoot, token: current.fileToken)
            }
            ensurePreviewStatPoller(ref: ref, tabId: tabId)
        }
    }

    // MARK: - Source Read, SSH Forward & Lifecycle Hooks

    private func launchLoadPreviewSource(ref: SessionRef, tabId: PreviewTab.ID, root: String, path: String) {
        guard isGatewayLiveForPreview(ref.gatewayId), let t = railTarget(for: ref) else { return }
        let key = PreviewTasks.TabKey(ref: ref, tabId: tabId)
        previewTasks.nextRequestGeneration &+= 1; let gen = previewTasks.nextRequestGeneration
        previewTasks.sourceGenerations[key] = gen
        let lifecycle = lifecycleGeneration, client = self.client, initial = OpenFile(ref: ref, profile: t.profile, root: root, path: path)
        rail.previews[ref]?.files[tabId] = initial
        Task { [weak self] in
            let content: LoadState<FileContent>
            do {
                let text = try await client.fsReadText(gatewayId: ref.gatewayId, profile: t.profile, sessionId: ref.sessionId, root: root, path: path)
                if text.binary {
                    content = .failed("This file is binary (\(text.mimeType)); source view shows text only.")
                } else {
                    let code = await CodeDocument.highlightOffMain(file: text, path: path)
                    content = .loaded(.text(text, code: code))
                }
            } catch { content = .failed(error.hermesMessage) }
            await MainActor.run {
                guard let self, self.isLifecycleActive(lifecycle), self.previewTasks.sourceGenerations[key] == gen else { return }
                self.previewTasks.sourceGenerations[key] = nil
                guard var pane = self.rail.previews[ref], pane.files[tabId]?.id == initial.id else { return }
                if case .loaded(.text(let text, _)) = content,
                   let idx = pane.tabs.firstIndex(where: { $0.id == tabId && $0.fileKind == .markdown }) {
                    pane.tabs[idx].markdownTruncated = text.truncated
                    if text.truncated { pane.tabs[idx].mode = .source }
                }
                pane.files[tabId]?.content = content
                self.rail.previews[ref] = pane
            }
        }
    }

    private func launchForwardPreview(ref: SessionRef, tabId: PreviewTab.ID, url: String, port: UInt16) {
        guard isGatewayLiveForPreview(ref.gatewayId) else { return }
        let key = PreviewTasks.TabKey(ref: ref, tabId: tabId)
        previewTasks.nextRequestGeneration &+= 1; let gen = previewTasks.nextRequestGeneration
        previewTasks.forwardGenerations[key] = gen; let lifecycle = lifecycleGeneration
        updatePreviewTab(ref, tabId) { $0.page = .loading; $0.loadError = nil }
        Task { [weak self] in
            guard let self else { return }
            do {
                let local = try await self.forwardPreviewPort(gatewayId: ref.gatewayId, remotePort: port)
                guard self.isLifecycleActive(lifecycle), self.previewTasks.forwardGenerations[key] == gen,
                      self.isGatewayLiveForPreview(ref.gatewayId),
                      self.rail.previews[ref]?.tabs.contains(where: { $0.id == tabId }) == true else {
                    if !self.forwardedPorts(gatewayId: ref.gatewayId).contains(port) { self.releasePreviewPort(gatewayId: ref.gatewayId, remotePort: port) }
                    return
                }
                self.previewTasks.forwardGenerations[key] = nil
                guard let forwarded = previewForwardedUrl(url: url, localPort: local) else {
                    let error: HermesError = .Protocol(message: "the forwarded address could not be built"); throw error
                }
                self.updatePreviewTab(ref, tabId) { $0.page = .loaded(forwarded); $0.origin = "http://127.0.0.1:\(local)" }
            } catch {
                guard self.isLifecycleActive(lifecycle), self.previewTasks.forwardGenerations[key] == gen else { return }
                self.previewTasks.forwardGenerations[key] = nil
                if error is CancellationError || !self.isGatewayLiveForPreview(ref.gatewayId) { return }
                let message: String = if case HermesError.Unavailable = error {
                    error.hermesMessage
                } else {
                    "This page is on the gateway host’s port \(port): \(error.hermesMessage)"
                }
                self.updatePreviewTab(ref, tabId) { $0.page = .failed(message) }
            }
        }
    }

    func onPreviewAppActiveChanged(_ active: Bool) {
        if !active {
            stopPreviewStatWork(); suspendFileBindings()
            previewTasks.forwardGenerations.removeAll(); dropSourceGenerations()
        } else { syncPreviewActivity(reconcileNow: true) }
    }

    func onPreviewGatewayConnected(_ gatewayId: String) {
        if visiblePreviewSession()?.gatewayId == gatewayId { syncPreviewActivity(reconcileNow: true) }
    }

    func onPreviewGatewayInactive(_ gatewayId: String) {
        cleanupPreview(gatewayId: gatewayId)
        for ref in Array(rail.previews.keys) where ref.gatewayId == gatewayId {
            guard var pane = rail.previews[ref] else { continue }
            for i in pane.tabs.indices {
                if pane.tabs[i].isFile {
                    pane.tabs[i].watch = PreviewTabWatch(backoffMs: previewTasks.statPollBaseMs)
                    if pane.tabs[i].usesWebView { pane.tabs[i].page = .loading }
                    pane.tabs[i].restRefused = false; pane.tabs[i].loadError = nil; pane.files[pane.tabs[i].id] = nil
                } else if case .web(_, _, _?) = pane.tabs[i].target {
                    pane.tabs[i].page = .loading
                    pane.tabs[i].origin = nil
                    pane.tabs[i].loadError = nil
                }
            }
            rail.previews[ref] = pane
        }
    }

    func onPreviewP2pSuspended(gatewayIds: Set<String>) {
        previewTasks.forwardGenerations = previewTasks.forwardGenerations.filter { !gatewayIds.contains($0.key.ref.gatewayId) }
        for ref in Array(rail.previews.keys) where gatewayIds.contains(ref.gatewayId) {
            guard var pane = rail.previews[ref] else { continue }
            var changed = false
            for i in pane.tabs.indices {
                if case .web(_, _, _?) = pane.tabs[i].target, pane.tabs[i].page?.error == nil {
                    pane.tabs[i].page = .loading
                    pane.tabs[i].origin = nil
                    changed = true
                }
            }
            if changed { rail.previews[ref] = pane }
        }
    }

    func cleanupPreview(for ref: SessionRef) { cleanupPreviewMatching { $0 == ref } }
    func cleanupPreview(gatewayId: String) { cleanupPreviewMatching { $0.gatewayId == gatewayId } }

    private func cleanupPreviewMatching(_ matches: (SessionRef) -> Bool) {
        closeFileBindings { matches($0.ref) }
        for (ref, pane) in rail.previews where matches(ref) {
            for tab in pane.tabs { if let token = tab.fileToken { previewTasks.activeServers.removeValue(forKey: token)?.server?.close() } }
        }
        previewTasks.forwardGenerations = previewTasks.forwardGenerations.filter { !matches($0.key.ref) }
        dropSourceGenerations { matches($0.ref) }
        if previewTasks.statPollOwner.map({ matches($0.ref) }) == true || previewTasks.activeStatTarget.map({ matches($0.ref) }) == true {
            stopPreviewStatWork()
        }
    }

    func shutdownPreview() {
        stopPreviewStatWork(); closeFileBindings { _ in true }
        previewTasks.activeServers.values.forEach { $0.server?.close() }; previewTasks.activeServers.removeAll()
        previewTasks.forwardGenerations.removeAll(); dropSourceGenerations()
        previewTasks.projectLoadsInFlight.removeAll(); workspaceToShow = nil
    }

    func forwardedPorts(gatewayId: String) -> Set<UInt16> {
        var ports = Set<UInt16>()
        for (ref, pane) in rail.previews where ref.gatewayId == gatewayId {
            for tab in pane.tabs { if case .web(_, _, let port?) = tab.target { ports.insert(port) } }
        }
        return ports
    }

    func changingPreviewTabs(gatewayId: String, _ change: () -> Void) {
        let before = forwardedPorts(gatewayId: gatewayId); change()
        for port in before.subtracting(forwardedPorts(gatewayId: gatewayId)).sorted() { releasePreviewPort(gatewayId: gatewayId, remotePort: port) }
    }

    private func dropTabState(ref: SessionRef, id: PreviewTab.ID) {
        closeFileBindings { $0.ref == ref && $0.tabId == id }
        if let token = rail.previews[ref]?.tabs.first(where: { $0.id == id })?.fileToken {
            previewTasks.activeServers.removeValue(forKey: token)?.server?.close()
        }
        let k = PreviewTasks.TabKey(ref: ref, tabId: id); previewTasks.forwardGenerations[k] = nil; previewTasks.sourceGenerations[k] = nil
    }

    private func updatePreviewTab(_ ref: SessionRef, _ id: PreviewTab.ID, _ change: (inout PreviewTab) -> Void) {
        guard var pane = rail.previews[ref], let i = pane.tabs.firstIndex(where: { $0.id == id }) else { return }
        change(&pane.tabs[i]); rail.previews[ref] = pane
    }

    private func ensureFileBinding(ref: SessionRef, tab: PreviewTab, profile: String, root: PreviewRoot, token: String, entryPath: String) {
        let expected = PreviewFileBinding(ref: ref, tabId: tab.id, profile: profile, token: token, root: root, entryPath: entryPath, reloadToken: tab.reloadToken)
        if previewTasks.fileBindings[token] == expected { return }
        closeFileBindings { $0.token == token || ($0.ref == ref && $0.tabId == tab.id) }
        previewTasks.fileBindings[token] = expected
    }

    private func closeFileBindings(where predicate: (PreviewFileBinding) -> Bool) {
        for (token, binding) in Array(previewTasks.fileBindings) where predicate(binding) {
            previewTasks.fileBindings.removeValue(forKey: token)
            previewTasks.activeServers.removeValue(forKey: token)?.server?.close()
        }
        previewTasks.activeServers = previewTasks.activeServers.filter { $0.value.server != nil }
    }

    private func suspendFileBindings(where predicate: (PreviewFileBinding) -> Bool = { _ in true }) {
        for (token, binding) in Array(previewTasks.fileBindings) where predicate(binding) {
            previewTasks.fileBindings.removeValue(forKey: token)
            if let server = previewTasks.activeServers[token]?.server, server.dropInFlightTasks() {
                previewTasks.activeServers.removeValue(forKey: token)
                server.close()
                updatePreviewTab(binding.ref, binding.tabId) { $0.reloadToken += 1; if $0.usesWebView { $0.page = .loading } }
            }
        }
        previewTasks.activeServers = previewTasks.activeServers.filter { $0.value.server != nil }
    }

    private func dropSourceGenerations(where predicate: (PreviewTasks.TabKey) -> Bool = { _ in true }) {
        for key in Array(previewTasks.sourceGenerations.keys) where predicate(key) {
            previewTasks.sourceGenerations.removeValue(forKey: key)
            if rail.previews[key.ref]?.files[key.tabId]?.content.isLoading == true {
                rail.previews[key.ref]?.files.removeValue(forKey: key.tabId)
            }
        }
    }

    private func stopPreviewStatWork() {
        previewTasks.statPollTask?.cancel(); previewTasks.statPollTask = nil
        previewTasks.statPollOwner = nil; previewTasks.statGeneration &+= 1; previewTasks.activeStatTarget = nil
    }
}
