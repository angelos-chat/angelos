import Foundation
import HermesCore

extension HermesAppModel {
    /// Quiet notice shown above the composer when a tab received content from the Share Extension.
    func isShareLanded(for tabId: ChatTab.ID) -> Bool {
        shareLandedTabs.contains(tabId)
    }

    func clearShareLandedIfEmpty(for tabId: ChatTab.ID) {
        let hasText = !(drafts[tabId]?.isEmpty ?? true)
        let hasAttachments = !(attachments[tabId]?.isEmpty ?? true)
        if !hasText && !hasAttachments {
            shareLandedTabs.remove(tabId)
            shareFailures[tabId] = nil
        }
    }

    /// Writes the active gateway's destination snapshot into the App Group container so the Share
    /// Extension can render variant A without network access or Keychain secrets. Deletes the
    /// snapshot when no gateway is configured (unpaired / removed).
    func syncShareDestinationSnapshot(store: ShareSnapshotStore = ShareSnapshotStore()) {
        guard let active = activeGateway else {
            store.delete()
            return
        }
        let groups = sidebar[active.id] ?? []
        let sessions = groups.flatMap(\.sessions)
        let profiles = bots.rosters[active.id]?.value ?? groups.map(\.profile)
        let rosterBots = profiles.map { profile in
            RosterBot(
                gatewayId: active.id,
                gatewayName: active.name,
                profile: profile,
                hermesHandleTaken: false,
                reachable: true
            )
        }
        var seenProjects: Set<String> = []
        var activeProjects: [ProjectNode] = []
        for (scope, load) in projectTrees where scope.gatewayId == active.id {
            if case .loaded(let tree) = load {
                for node in tree.projects where !node.isNoProject && seenProjects.insert(node.id).inserted {
                    activeProjects.append(node)
                }
            }
        }
        let snapshot = ShareDestinationSnapshot.build(
            gatewayId: active.id,
            gatewayName: active.name,
            sessions: sessions,
            bots: rosterBots,
            projects: activeProjects
        )
        try? store.write(snapshot)
    }

    /// Handles an incoming `angelos://share/<uuid>` or `angelos://pair` URL delivered by
    /// `RootView.onOpenURL`.
    @discardableResult
    func handleIncomingShareURL(
        _ url: URL,
        inWindow window: String? = nil,
        store: PendingShareStore = PendingShareStore()
    ) -> Bool {
        if url.scheme?.lowercased() == "angelos", url.host?.lowercased() == "pair" {
            presentGatewayEditor(.new, inWindow: window)
            return true
        }
        guard let shareId = PendingShareStore.parseHandoffURL(url) else { return false }
        openedByShare = false
        deferredShareId = shareId
        resumePendingShare(store: store)
        return true
    }

    /// On cold launch retry only the requested share. Never open an older chat over it.
    func resumePendingShare(store: PendingShareStore = PendingShareStore()) {
        if let id = deferredShareId {
            consumePendingShare(id: id, store: store)
        } else if !openedByShare {
            consumePendingShare(store: store)
        }
    }

    /// Checks the App Group `pending-share/` directory (on launch, foreground, or URL open),
    /// discards shares older than 24 h, opens the chosen destination, and lands attachments + text
    /// into that chat's composer without ever sending.
    @discardableResult
    func consumePendingShare(
        id: String? = nil,
        store: PendingShareStore = PendingShareStore(),
        now: Date = Date(),
        resolvedBot: (PendingShareManifest.Destination, BotChatOpen)? = nil,
        foreground: Bool = true
    ) -> Bool {
        guard !isShutDown else { return false }
        var target: ChatTab.ID?
        guard let consumed = store.consume(id: id, now: now, remainingCapacity: { manifest in
            let destination = manifest.destination
            if let resolvedBot, resolvedBot.0 != destination { return nil }
            if case .botChat(let gatewayId, let profile, let canonical, _) = destination,
               canonical?.isEmpty ?? true, resolvedBot == nil {
                resolveSharedBot(manifest, gatewayId: gatewayId, profile: profile, store: store)
                return nil
            }
            guard didStart, let id = resolveShareDestination(destination, open: resolvedBot?.1, foreground: foreground) else { return nil }
            target = id
            return ComposerAttachment.maxTotalBytes - (attachments[id] ?? []).reduce(0) { $0 + $1.data.count }
        }), let tabId = target else { return false }
        let manifest = consumed.manifest
        for attachment in consumed.attachments {
            addAttachment(attachment, to: tabId)
        }
        if !manifest.composerText.isEmpty {
            let existing = draft(for: tabId)
            let merged: String
            if existing.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                merged = manifest.composerText
            } else if existing.hasSuffix("\n") {
                merged = existing + manifest.composerText
            } else {
                merged = existing + "\n" + manifest.composerText
            }
            setDraft(merged, for: tabId)
        }
        shareFailures[tabId] = consumed.failures.isEmpty ? nil : consumed.failures.map { Self.redactedMcpText($0) }
        if !consumed.attachments.isEmpty || !manifest.composerText.isEmpty {
            shareLandedTabs.insert(tabId)
        }
        if foreground {
            composerFocusRequest = tabId
            chatToShow = tabId
        }
        if deferredShareId == manifest.id {
            deferredShareId = nil
            openedByShare = true
        }
        return true
    }

    // Keep the manifest staged during the RPC. Re-read its exact ID and current attachment budget
    // once the chat exists. Calling the client directly avoids the normal open's compatibility intro.
    private func resolveSharedBot(_ manifest: PendingShareManifest, gatewayId: String, profile: String,
                                  store: PendingShareStore) {
        // Preserve the exact share and the original selection across an in-flight dial.
        // setConnectionState resumes it when this gateway connects.
        if deferredShareId == nil { deferredShareId = manifest.id }
        guard deferredShareId == manifest.id else { return }
        if deferredBotShare == nil { deferredBotShare = (gatewayId, store, selectedTabId, false) }
        guard didStart, gateway(gatewayId) != nil, isConnected(gatewayId),
              resolvingBotShares.insert(manifest.id).inserted else { return }
        let previous = deferredBotShare?.previous
        let lifecycle = lifecycleGeneration
        Task {
            defer {
                resolvingBotShares.remove(manifest.id)
                if deferredShareId == manifest.id, deferredBotShare?.retryAfterOpen == true {
                    deferredBotShare?.retryAfterOpen = false
                    resumePendingShare(store: store)
                }
            }
            guard isLifecycleActive(lifecycle), isConnected(gatewayId) else { return }
            let open: BotChatOpen?
            do {
                open = try await client.openBotChat(gatewayId: gatewayId, profile: profile,
                                                    canonicalSessionId: nil, create: true)
            } catch HermesError.NotConnected {
                return // The socket dropped between the state check and the RPC.
            } catch {
                open = nil
            }
            guard isLifecycleActive(lifecycle), !Task.isCancelled, isConnected(gatewayId) else { return }
            guard let open, !open.sessionId.isEmpty, gateway(gatewayId) != nil,
                  open.snapshot.map({ $0.sessionId == open.sessionId && $0.profile == profile }) ?? true else {
                if deferredShareId != manifest.id || deferredBotShare?.retryAfterOpen == true { return }
                lastError = "Couldn’t open the bot chat. Your share is saved. Reopen the app to retry."
                return
            }
            let focus = previous == selectedTabId && !openedByShare && (deferredShareId == nil || deferredShareId == manifest.id)
            consumePendingShare(id: manifest.id, store: store, resolvedBot: (manifest.destination, open), foreground: focus)
        }
    }

    private func resolveShareDestination(_ destination: PendingShareManifest.Destination,
                                         open: BotChatOpen?, foreground: Bool) -> ChatTab.ID? {
        let targetTabId: ChatTab.ID?
        switch destination {
        case .existingChat(let gatewayId, let sessionId, let profile, let title, let projectName):
            guard gateway(gatewayId) != nil else { return nil }
            openSession(gatewayId: gatewayId, sessionId: sessionId, profile: profile, title: title)
            targetTabId = tabs.first(where: { $0.ref == SessionRef(gatewayId: gatewayId, sessionId: sessionId) })?.id
            if let targetTabId, let projectName, !projectName.isEmpty {
                setTabProjectLabel(targetTabId, projectName)
            }

        case .botChat(let gatewayId, let profile, let canonicalSessionId, let label):
            guard gateway(gatewayId) != nil, let id = open?.sessionId ?? canonicalSessionId, !id.isEmpty else { return nil }
            let ref = SessionRef(gatewayId: gatewayId, sessionId: id)
            if let snapshot = open?.snapshot {
                _ = adoptAttachedSession(snapshot, gatewayId: gatewayId, profile: profile, title: label, foreground: foreground)
            } else {
                openSession(gatewayId: gatewayId, sessionId: id, profile: profile, title: label, foreground: foreground)
            }
            guard let tab = tabs.first(where: { $0.ref == ref }) else { return nil }
            bots.chats[ref] = "\(gatewayId)::\(tab.profile)"
            scheduleBotRosterRefresh(gatewayId)
            targetTabId = tab.id

        case .newChat(let gatewayId, let profile):
            guard gateway(gatewayId) != nil else { return nil }
            newSession(gatewayId: gatewayId, profile: profile)
            targetTabId = selectedTabId

        case .newDraft(let gatewayId, let profile, let projectId, let projectName, let projectPath):
            guard gateway(gatewayId) != nil else { return nil }
            newSession(
                gatewayId: gatewayId,
                profile: profile,
                cwd: projectPath,
                projectId: projectId,
                projectLabel: projectName
            )
            targetTabId = selectedTabId
        }

        return targetTabId
    }
}
