import Foundation
import HermesCore

extension HermesAppModel {
    // MARK: - Notification preferences

    var isAppActive: Bool {
        botTasks.appActive
    }

    func setNotificationsEnabled(_ enabled: Bool) {
        guard notificationPreferences.enabled != enabled else { return }
        notificationPreferences.enabled = enabled
        notificationPreferences.save(to: defaults)
        if enabled {
            notificationDeliverer.requestAuthorizationIfNeeded()
        } else {
            let ids = Array(activePromptNotifications.keys)
            activePromptNotifications.removeAll()
            notificationDeliverer.withdraw(identifiers: ids + kanbanTasks.needsTracker.allNotificationIds())
        }
        syncDockBadge(requestAttention: false)
    }

    func setNotificationSoundEnabled(_ enabled: Bool) {
        guard notificationPreferences.soundEnabled != enabled else { return }
        notificationPreferences.soundEnabled = enabled
        notificationPreferences.save(to: defaults)
    }

    func setDockBadgeEnabled(_ enabled: Bool) {
        guard notificationPreferences.dockBadgeEnabled != enabled else { return }
        notificationPreferences.dockBadgeEnabled = enabled
        notificationPreferences.save(to: defaults)
        syncDockBadge(requestAttention: false)
    }

    func requestNotificationAuthorization() {
        notificationDeliverer.requestAuthorizationIfNeeded()
    }

    func requestNotificationAuthorizationIfEnabled() {
        guard notificationPreferences.enabled else { return }
        notificationDeliverer.requestAuthorizationIfNeeded()
    }

    func notificationAuthorizationStatus() async -> NotificationAuthorizationStatus {
        await notificationDeliverer.authorizationStatus()
    }

    // MARK: - Prompt notification lifecycle

    /// Extract a notification payload before `state.apply(event)` runs so duplicate / re-delivered
    /// live prompts and interrupted turns can be filtered out accurately.
    func preparePromptNotification(
        for event: SessionEvent,
        in state: SessionState,
        ref: SessionRef
    ) -> AppNotificationFormatter.PreparedPrompt? {
        guard !state.interrupted else { return nil }
        switch event {
        case .approvalRequested(let prompt):
            let suppressed = state.entries.last { entry in
                if case .approval(let a) = entry { return a.promptId == prompt.promptId }
                return false
            }.map { entry -> Bool in
                if case .approval(let a) = entry {
                    return a.executionGeneration == prompt.executionGeneration
                        || ApprovalRequest.isStaleGeneration(prompt.executionGeneration, comparedTo: a.executionGeneration)
                }
                return false
            } ?? false
            guard !suppressed else { return nil }
        case .clarifyRequested(let prompt):
            guard !state.entries.contains(where: { $0.id == "clarify-\(prompt.requestId)" }) else { return nil }
        case .sudoRequested(let prompt):
            guard !state.secureInputs.contains(where: { $0.requestId == prompt.requestId }) else { return nil }
        case .secretRequested(let prompt):
            guard !state.secureInputs.contains(where: { $0.requestId == prompt.requestId }) else { return nil }
        default:
            return nil
        }

        let sessionTitle = state.title ?? sidebarRow(for: ref)?.title
        let gatewayName = gateway(ref.gatewayId)?.name
        return AppNotificationFormatter.prepare(
            event: event,
            ref: ref,
            sessionTitle: sessionTitle,
            gatewayName: gatewayName,
            sound: notificationPreferences.soundEnabled
        )
    }

    /// Reconcile OS notifications, Dock badge/bounce, and the in-app banner after applying `event`.
    func handleSessionNotification(
        for ref: SessionRef,
        event: SessionEvent,
        prepared: AppNotificationFormatter.PreparedPrompt?,
        onScreen: Bool
    ) {
        var requestAttention = false
        if let prepared {
            let id = prepared.payload.identifier
            let alreadyTracked: Bool = if let tracked = activePromptNotifications[id] {
                tracked.executionGeneration == prepared.executionGeneration
                    || ApprovalRequest.isStaleGeneration(prepared.executionGeneration, comparedTo: tracked.executionGeneration)
            } else {
                false
            }
            if !alreadyTracked {
                if !isAppActive || !onScreen {
                    if notificationPreferences.enabled {
                        activePromptNotifications[id] = (
                            ref: ref,
                            requestId: prepared.payload.requestId,
                            executionGeneration: prepared.executionGeneration
                        )
                        notificationDeliverer.deliver(prepared.payload)
                        if !isAppActive {
                            requestAttention = true
                        }
                    } else if !isAppActive && notificationPreferences.dockBadgeEnabled {
                        requestAttention = true
                    }
                }
                if !onScreen {
                    promptBanner = prepared.banner
                }
            }
        }

        if case .promptSettled(let promptId) = event {
            withdrawPromptNotification(ref: ref, requestId: promptId, syncDock: false)
        }

        syncDockBadge(requestAttention: requestAttention)
    }

    /// Unconditionally withdraws the notification and in-app banner for `(ref, requestId)` (used
    /// for `promptSettled`, clarify, and secure prompts).
    func withdrawPromptNotification(ref: SessionRef, requestId: String, syncDock: Bool = true) {
        let id = AppNotificationFormatter.notificationIdentifier(ref: ref, requestId: requestId)
        activePromptNotifications.removeValue(forKey: id)
        notificationDeliverer.withdraw(identifiers: [id])
        if promptBanner?.id == id {
            promptBanner = nil
        }
        if syncDock {
            syncDockBadge(requestAttention: false)
        }
    }

    /// Withdraws the notification and in-app banner for `(ref, requestId)` only when their tracked
    /// `executionGeneration` matches `matchingGeneration` exactly (including `nil == nil`), so a
    /// late response for an older or `nil`-generation approval never withdraws a newer numbered
    /// generation's alert.
    func withdrawPromptNotification(
        ref: SessionRef,
        requestId: String,
        matchingGeneration: Int64?,
        syncDock: Bool = true
    ) {
        let id = AppNotificationFormatter.notificationIdentifier(ref: ref, requestId: requestId)
        var withdrewNotification = false
        if let tracked = activePromptNotifications[id] {
            guard tracked.executionGeneration == matchingGeneration else { return }
            activePromptNotifications.removeValue(forKey: id)
            notificationDeliverer.withdraw(identifiers: [id])
            withdrewNotification = true
        }
        if let banner = promptBanner, banner.id == id {
            if banner.executionGeneration == matchingGeneration {
                promptBanner = nil
                if !withdrewNotification {
                    notificationDeliverer.withdraw(identifiers: [id])
                    withdrewNotification = true
                }
            } else {
                // Banner belongs to a different generation; leave both banner and OS notification intact.
                return
            }
        }
        if !withdrewNotification {
            let hasOtherPendingApproval = sessions[ref]?.entries.contains { entry in
                if case .approval(let a) = entry {
                    return a.promptId == requestId
                        && a.resolution == nil
                        && a.executionGeneration != matchingGeneration
                }
                return false
            } ?? false
            if !hasOtherPendingApproval {
                notificationDeliverer.withdraw(identifiers: [id])
            }
        }
        if syncDock {
            syncDockBadge(requestAttention: false)
        }
    }

    func withdrawNotifications(for ref: SessionRef) {
        withdrawNotifications { $0 == ref }
    }

    func withdrawNotifications(gatewayId: String) {
        withdrawNotifications { $0.gatewayId == gatewayId }
    }

    private func withdrawNotifications(matching: (SessionRef) -> Bool) {
        let ids = activePromptNotifications.compactMap { matching($0.value.ref) ? $0.key : nil }
        for id in ids { activePromptNotifications.removeValue(forKey: id) }
        notificationDeliverer.withdraw(identifiers: ids)
        if let banner = promptBanner, matching(banner.ref) { promptBanner = nil }
        syncDockBadge(requestAttention: false)
    }

    /// After `resume` replaces a session snapshot, withdraw notifications whose request IDs are no
    /// longer pending, and keep the Dock badge accurate.
    func reconcileLoadedNotifications(for ref: SessionRef) {
        let stillPending = pendingRequestIds(in: sessions[ref])
        let stale = activePromptNotifications.compactMap { id, entry in
            (entry.ref == ref && !stillPending.contains(entry.requestId)) ? id : nil
        }
        for id in stale {
            activePromptNotifications.removeValue(forKey: id)
        }
        notificationDeliverer.withdraw(identifiers: stale)
        if let banner = promptBanner, banner.ref == ref, !stillPending.contains(banner.requestId) {
            promptBanner = nil
        }
        syncDockBadge(requestAttention: false)
    }

    /// When a session comes onto screen while the app is active, clear any in-app banner or
    /// delivered Notification Center alert for it. The Dock badge remains until prompts are answered.
    func clearDeliveredNotificationsOnScreen(for ref: SessionRef) {
        if promptBanner?.ref == ref {
            promptBanner = nil
        }
        guard isAppActive else { return }
        let matching = activePromptNotifications.compactMap { id, entry in
            entry.ref == ref ? id : nil
        }
        guard !matching.isEmpty else { return }
        for id in matching {
            activePromptNotifications.removeValue(forKey: id)
        }
        notificationDeliverer.withdraw(identifiers: matching)
    }

    func handleAppActiveChanged(_ active: Bool) {
        guard active else { return }
        for ref in Set(tabs.compactMap(\.ref)) where isOnScreen(ref) {
            clearDeliveredNotificationsOnScreen(for: ref)
        }
    }

    /// A notice or the in-app banner was tapped: open its chat, and leave it in `chatToShow` for
    /// the phone's navigation to push (on a launch from the notice, once the first view is up).
    func openSessionFromNotification(_ ref: SessionRef) {
        // A notice outliving its gateway has nothing to open.
        guard gateway(ref.gatewayId) != nil else { return }
        let profile = sessions[ref]?.profile
            ?? sidebarRow(for: ref)?.profile
            ?? tabs.first(where: { $0.ref == ref })?.profile
            ?? selectedProfile(for: ref.gatewayId)
        let sessionTitle = sessions[ref]?.title ?? sidebarRow(for: ref)?.title
        openSession(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile, title: sessionTitle)
        if promptBanner?.ref == ref {
            promptBanner = nil
        }
        let matching = activePromptNotifications.compactMap { id, entry in
            entry.ref == ref ? id : nil
        }
        if !matching.isEmpty {
            for id in matching {
                activePromptNotifications.removeValue(forKey: id)
            }
            notificationDeliverer.withdraw(identifiers: matching)
        }
        chatToShow = tabs.first { $0.ref == ref }?.id
    }

    /// How a notice iOS is about to show while the app is in front should look, so it never
    /// doubles what the app shows: not at all for the chat on screen (its card shows the request),
    /// in Notification Center with its sound but no banner while the in-app banner shows it, and as
    /// a banner otherwise (also when the app is in front but not active: Control Center, the app
    /// switcher, a system alert).
    func noticePresentation(for ref: SessionRef, identifier: String) -> NoticePresentation {
        if isGatewayPaused(ref.gatewayId) { return .hidden }
        guard isAppActive else { return .banner }
        if isOnScreen(ref) { return .hidden }
        return promptBanner?.id == identifier ? .listed : .banner
    }

    /// An open chat still works or waits on the owner: a turn runs, or a request waits for an
    /// answer; or a P2P invite is being redeemed. Leaving the screen then, the app asks iOS for a
    /// little more time, so the gateway sockets (and the P2P runtime) stay up and a request that
    /// comes meanwhile still notifies (`BackgroundWorkHold`).
    var hasBackgroundWork: Bool {
        p2pRedeemState.isPairing
            || sessionMarks.contains { ref, mark in
                !isGatewayPaused(ref.gatewayId) && (mark.isRunning || mark.pendingRequests > 0)
            }
            // Only the currently open group room counts as background work: a closed room stops
            // polling, so its last `working` snapshot must not hold background time forever.
            || groups.open.flatMap { ref in
                !isGatewayPaused(ref.gatewayId) && groups.screens[ref]?.working == true
            } == true
    }

    func openPromptBanner(_ banner: PromptBanner) {
        openSessionFromNotification(banner.ref)
    }

    func dismissPromptBanner() {
        promptBanner = nil
    }

    func clearNotificationsOnShutdown() {
        let ids = Array(activePromptNotifications.keys)
        activePromptNotifications.removeAll()
        promptBanner = nil
        notificationDeliverer.withdraw(identifiers: ids)
        lastDockBadgeCount = 0
        notificationDeliverer.updateDock(pendingCount: 0, requestAttention: false)
    }

    var totalPendingNotificationCount: Int {
        sessions.reduce(0) { total, entry in
            isGatewayPaused(entry.key.gatewayId) ? total : total + entry.value.pendingNotificationCount
        }
    }

    func syncDockBadge(requestAttention: Bool = false) {
        let count = notificationPreferences.dockBadgeEnabled ? totalPendingNotificationCount : 0
        if count != lastDockBadgeCount || requestAttention {
            lastDockBadgeCount = count
            notificationDeliverer.updateDock(pendingCount: count, requestAttention: requestAttention)
        }
    }

    private func pendingRequestIds(in state: SessionState?) -> Set<String> {
        guard let state else { return [] }
        var ids = Set<String>()
        for entry in state.entries where entry.isPendingRequest {
            switch entry {
            case .approval(let a): ids.insert(a.promptId)
            case .clarify(let c): ids.insert(c.requestId)
            default: break
            }
        }
        if !state.interrupted {
            for item in state.secureInputs {
                ids.insert(item.requestId)
            }
        }
        return ids
    }
}
