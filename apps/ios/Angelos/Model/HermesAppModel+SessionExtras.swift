import Foundation
import HermesCore

/// Where a file the app writes (a session export, a downloaded file) is saved: on iOS, a place the
/// owner picks in Files (`Platform/DocumentExporter.swift`, set by the app at launch; `nil` in the
/// Linux harness). The model only names the bytes and the suggested name. A MIME `contentType`
/// limits the name's extension; an empty one allows any.
@MainActor
protocol FileSaving {
    func save(_ data: Data, suggestedName: String, contentType: String) async -> FileSaveOutcome
    /// Save a copy of a file already on this device (a download from the gateway, written to a
    /// temporary folder first: iOS asks where to save only for a file that exists).
    func export(_ file: URL) async -> FileSaveOutcome
}

enum FileSaveOutcome: Equatable, Sendable {
    case saved(URL)
    case cancelled
    case failed(String)
}

enum FileSavers {
    /// `nil`: the app sets its saver at launch (`AngelosApp`), so the model stays free of UIKit.
    @MainActor
    static func platform() -> (any FileSaving)? {
        nil
    }
}

/// A pin / unread value this app wrote and no sidebar read has confirmed yet. A read already in
/// flight when the write went out still carries the old value; until a read shows the new one (or
/// the guard's 10 s pass) the written value outranks it, as desktop's write guards do
/// (`session-unread-remote.ts:13-17,28,47-51`; pins `session-index.ts:53-59,83-90`).
struct FlagWrite: Equatable, Sendable {
    var pinned: Bool?
    var unread: Bool?
    var at: Date

    /// Desktop's `UNREAD_WRITE_GUARD_MS`.
    static let window: TimeInterval = LiveSync.flagWriteGuard
}

extension HermesAppModel {
    // MARK: - Pins and unread marks

    /// The gateway's credential reads REST. Pins, unread marks, export and Archived Chats are REST
    /// only (desktop has no socket path for them), so a ticket gateway does not offer them.
    func hasRestAccess(_ gatewayId: String) -> Bool {
        client.hasRestAccess(gatewayId: gatewayId)
    }

    /// A sheet of the main window is open (each presents a sudo / secret prompt itself then).
    /// The Bots tab's own presentations count too: the New Group Chat sheet and the Bot Screen
    /// full-screen cover sit under the root's sheets, alerts and prompt banner.
    var hasOpenSheet: Bool {
        rail.openFile != nil || renameRequest != nil || pendingConfirmation != nil || projectEditor != nil
            || projectFolders != nil || repoReview != nil || archivedChatsShown || bots.editor != nil || capabilities.shown
            || commandCenter.shown || sessionImport.shown || starmap.shown
            || groups.creating || groups.presentedScreenCover != nil || groups.screenCoverVisible
            || windowModals.values.contains {
                $0.presentedScreenCover != nil || $0.screenCoverVisible
                    || ($0.active.map { !$0.isPrompt } ?? false)
            }
    }

    /// Archived Chats can show something: a listed gateway that is connected and reads REST, and
    /// no sudo / secret prompt waiting (its sheet would have to give way).
    var canShowArchivedChats: Bool {
        presentedSecureInput == nil && listedGateways.contains { isConnected($0.id) && hasRestAccess($0.id) }
    }

    /// A gateway's pinned rows, newest activity first: desktop's Pinned section falls back to the
    /// server's `pinned` flag in list order (`sidebar/session-index.ts:60-97`); this app keeps no
    /// pin order of its own.
    func pinnedRows(gatewayId: String) -> [PinnedRow] {
        HermesCore.pinnedRows(groups: sidebar[gatewayId] ?? [])
    }

    /// The row's dot: a turn that finished off screen here, or the gateway's own unread mark
    /// (desktop feeds its dot from both, `store/session-unread-remote.ts:5-11`).
    func isMarkedUnread(_ ref: SessionRef) -> Bool {
        sessionMarks[ref]?.unread == true || sidebarRow(for: ref)?.unread == true
    }

    func isPinned(_ ref: SessionRef) -> Bool {
        sidebarRow(for: ref)?.pinned == true
    }

    /// Pin or unpin: the row moves at once and moves back if the gateway refuses (desktop paints
    /// first and rolls back visibly, `store/session-pin-sync.ts`).
    func setPinned(_ t: SessionTarget, _ pinned: Bool) async {
        let before = sidebarRow(for: t.ref)?.pinned ?? !pinned
        updateSidebarRows(t.ref) { $0.pinned = pinned }
        noteFlagWrite(t.ref, pinned: pinned)
        let done = await edit(t.ref) {
            try await client.setSessionPinned(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, pinned: pinned)
        }
        if done == nil {
            flagWrites[t.ref]?.pinned = nil
            updateSidebarRows(t.ref) { $0.pinned = before }
        }
    }

    /// "Mark as unread" arms the gateway's mark; "Mark as read" clears this app's dot and, when the
    /// gateway has a mark, that too (`session-actions-menu.tsx:390-417`, `markSessionUnread`).
    func setUnreadMark(_ t: SessionTarget, _ unread: Bool) async {
        if !unread {
            clearUnreadDot(t.ref)
            guard sidebarRow(for: t.ref)?.unread == true else { return }
        }
        updateSidebarRows(t.ref) { $0.unread = unread }
        noteFlagWrite(t.ref, unread: unread)
        let done = await edit(t.ref) {
            try await client.setSessionUnread(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, unread: unread)
        }
        if done == nil {
            flagWrites[t.ref]?.unread = nil
            updateSidebarRows(t.ref) { $0.unread = !unread }
        }
    }

    /// Showing a session clears its gateway mark, best effort (`clearUnreadOnOpen`): a failed write
    /// puts the dot back until a refresh says otherwise.
    func clearUnreadMarkOnOpen(_ ref: SessionRef, profile: String) {
        guard sidebarRow(for: ref)?.unread == true else { return }
        updateSidebarRows(ref) { $0.unread = false }
        noteFlagWrite(ref, unread: false)
        Task {
            do {
                _ = try await client.setSessionUnread(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile, unread: false)
            } catch {
                flagWrites[ref]?.unread = nil
                updateSidebarRows(ref) { $0.unread = true }
            }
        }
    }

    private func noteFlagWrite(_ ref: SessionRef, pinned: Bool? = nil, unread: Bool? = nil, now: Date = Date()) {
        var write = flagWrites[ref] ?? FlagWrite(at: now)
        if let pinned { write.pinned = pinned }
        if let unread { write.unread = unread }
        write.at = now
        flagWrites[ref] = write
    }

    /// After a sidebar read: a written value the read confirms releases its guard; one it
    /// contradicts is put back while the guard lasts (a read that left before the write).
    func reapplyFlagWrites(gatewayId: String, now: Date = Date()) {
        for (ref, write) in flagWrites where ref.gatewayId == gatewayId {
            guard now.timeIntervalSince(write.at) < FlagWrite.window else {
                flagWrites[ref] = nil
                continue
            }
            guard let row = sidebarRow(for: ref) else { continue }
            var kept = write
            if let pinned = write.pinned {
                if row.pinned == pinned { kept.pinned = nil } else { updateSidebarRows(ref) { $0.pinned = pinned } }
            }
            if let unread = write.unread {
                if row.unread == unread { kept.unread = nil } else { updateSidebarRows(ref) { $0.unread = unread } }
            }
            flagWrites[ref] = kept.pinned == nil && kept.unread == nil ? nil : kept
        }
    }

    // MARK: - Export

    /// Desktop's "Export" (`lib/session-export.ts`): the session as JSON, saved where the user
    /// picks (a save panel proposing desktop's file name).
    func exportSession(_ t: SessionTarget) async {
        // The save panel is modal: it would hide a waiting sudo / secret prompt.
        guard presentedSecureInput == nil else { return }
        let title = sidebarRow(for: t.ref)?.title ?? sessions[t.ref]?.title ?? t.title
        guard let export = await edit(t.ref, {
            try await client.exportSession(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, title: title)
        }) else {
            lastError = lastError.map { "Could not export session: \($0)" }
            return
        }
        guard let fileSaver else {
            lastError = "Could not export session: saving files is not available here."
            return
        }
        switch await fileSaver.save(Data(export.json.utf8), suggestedName: export.filename, contentType: "application/json") {
        case .saved: lastNotice = "Session exported"
        case .cancelled: break
        case .failed(let message): lastError = "Could not export session: \(message)"
        }
    }

    // MARK: - Archived Chats

    /// The gateway / profile lists Archived Chats shows: each listed, connected gateway's profiles
    /// (on a gateway that reads REST: the list is a REST route).
    var archivedChatScopes: [ProfileScope] {
        listedGateways.filter { isConnected($0.id) && hasRestAccess($0.id) }.flatMap { gateway in
            (sidebar[gateway.id] ?? []).map { ProfileScope(gatewayId: gateway.id, profile: $0.profile.name) }
        }
    }

    /// Open Archived Chats (desktop's Settings → Sessions list) and read every list.
    func showArchivedChats() {
        guard canShowArchivedChats else { return }
        archivedChatsShown = true
        Task { await reloadArchivedChats() }
    }

    func reloadArchivedChats() async {
        await withTaskGroup(of: Void.self) { group in
            for scope in archivedChatScopes {
                group.addTask { await self.loadArchivedChats(scope) }
            }
        }
    }

    /// One gateway profile's archived chats, newest activity first.
    func loadArchivedChats(_ scope: ProfileScope) async {
        archivedChats[scope] = .loading
        do {
            let rows = try await client.archivedSessions(gatewayId: scope.gatewayId, profile: scope.profile)
            archivedChats[scope] = .loaded(ChatActivityOrder.newestFirst(rows, by: \.updatedAt))
        } catch {
            archivedChats[scope] = .failed(error.hermesMessage)
        }
    }

    func archivedChatTarget(_ row: SessionSummary, in scope: ProfileScope) -> SessionTarget {
        let ref = SessionRef(gatewayId: scope.gatewayId, sessionId: row.sessionId)
        return SessionTarget(ref: ref, profile: scope.profile, title: title(for: ref, fallback: row.title))
    }

    /// Unarchive (`setArchived`): the row leaves the list and the sidebar reads it back.
    func restoreArchivedChat(_ row: SessionSummary, in scope: ProfileScope) async {
        await setArchived(archivedChatTarget(row, in: scope), false)
    }

    /// Delete for good: asks first (desktop confirms, `sessions-settings.tsx:112-122`); the
    /// Archived Chats sheet shows the question, as it is itself a sheet.
    func requestDeleteArchivedChat(_ row: SessionSummary, in scope: ProfileScope) {
        archivedDeletion = archivedChatTarget(row, in: scope)
    }

    /// The user confirmed: delete it (`delete`, which also drops it from every list).
    func confirmArchivedDeletion(_ confirmed: SessionTarget? = nil) async {
        guard let target = confirmed ?? archivedDeletion else { return }
        archivedDeletion = nil
        await delete(target)
    }

    /// Desktop's words (`settings.sessions.deleteConfirm`).
    static func archivedDeletionQuestion(_ target: SessionTarget) -> String {
        HermesCore.archivedDeletionQuestion(title: target.title)
    }

    /// A restored or deleted session leaves every Archived Chats list.
    func forgetArchivedChat(_ ref: SessionRef) {
        for (scope, state) in archivedChats where scope.gatewayId == ref.gatewayId {
            if case .loaded(var rows) = state, rows.contains(where: { $0.sessionId == ref.sessionId }) {
                rows.removeAll { $0.sessionId == ref.sessionId }
                archivedChats[scope] = .loaded(rows)
            }
        }
    }
}
