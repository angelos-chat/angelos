import Foundation
import HermesCore

/// The phone's chats: one on screen at a time, pushed from a list (Chats, Projects, Telegram). The
/// model still keeps them as tabs (the Mac's), so a chat's draft and stream live in its tab while
/// it is shown.
extension HermesAppModel {
    /// The selected profile's listing on a gateway (the first one until a profile is chosen).
    func selectedProfileSessions(gatewayId: String) -> ProfileSessions? {
        let groups = sidebar[gatewayId] ?? []
        let profile = selectedProfile(for: gatewayId)
        return groups.first { $0.profile.name == profile } ?? groups.first
    }

    /// The chats the Chats list shows for a gateway: the selected profile's own sessions, by
    /// most recent activity. Archived ones, cron runs (under Cron Jobs) and pinned ones
    /// (in the Pinned rows above) are left out.
    func chatListSessions(gatewayId: String) -> [SessionSummary] {
        let sessions = selectedProfileSessions(gatewayId: gatewayId)?.listedSessions ?? []
        return ChatActivityOrder.newestFirst(sessions.filter { !$0.archived }, by: \.updatedAt)
    }

    /// Open a stored session and return the tab that shows it.
    func openChat(gatewayId: String, session: SessionSummary) -> ChatTab.ID? {
        openChat(SessionRef(gatewayId: gatewayId, sessionId: session.sessionId), profile: session.profile, title: session.title)
    }

    /// Open `ref` (a search hit, a cron run, a pinned row) and return the tab that shows it.
    func openChat(_ ref: SessionRef, profile: String, title: String?) -> ChatTab.ID? {
        openSession(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile, title: title)
        return tabs.first { $0.ref == ref }?.id
    }

    /// A new chat on `gatewayId`; its session is created by the first message.
    func startChat(gatewayId: String) -> ChatTab.ID? {
        newSession(gatewayId: gatewayId)
        return selectedTabId
    }

    /// Whether the header `+` button is enabled for `tab`. Always allowed to start a local draft
    /// (even offline; sending is disabled offline) once an existing session finishes loading.
    func canStartNewChat(from tab: ChatTab) -> Bool {
        guard let ref = tab.ref else { return true }
        guard let session = sessionBox(for: ref) else { return false }
        return session.historyLoaded || historyView(for: tab).failure != nil
    }

    /// Header `+` and bot menu always open a fresh local draft (no gateway `session.create` yet).
    func startChat(gatewayId: String, profile: String, from current: ChatTab? = nil) -> ChatTab.ID? {
        if let current, current.sessionId == nil {
            leaveDraft(current.id)
        }
        newSession(gatewayId: gatewayId, profile: profile.isEmpty ? "default" : profile)
        return selectedTabId
    }

    func otherChats(for bot: RosterBot) -> [SessionSummary] {
        let group = sidebar[bot.gatewayId]?.first { $0.profile.name == bot.name }
        return botOtherChats(bot: bot, rows: group?.sessions ?? [])
    }

    /// A new chat in a project's folder.
    func startChat(in project: ProjectNode, scope: ProfileScope) -> ChatTab.ID? {
        newSession(in: project, scope: scope)
        return selectedTabId
    }

    /// Nothing waits on the tab: no turn running, no question for the owner, nothing typed,
    /// attached, recording, transcribing, or waiting for dictation recovery.
    func isIdle(_ tabId: ChatTab.ID) -> Bool {
        guard let tab = tab(tabId) else { return true }
        if !draft(for: tabId).isEmpty || !(attachments[tabId] ?? []).isEmpty { return false }
        if voice.recordingTabId == tabId || voice.transcribingTabId == tabId || hasPendingDictationClip(for: tabId) {
            return false
        }
        guard let ref = tab.ref, let mark = sessionMarks[ref] else { return true }
        return !mark.isRunning && mark.pendingRequests == 0 && mark.secureInput == nil
    }

    /// Close the chats the owner has left that nothing waits on, which detaches their sessions,
    /// and keep `shown`. A chat with a turn running or a question waiting stays attached, so its
    /// approvals still arrive; a later call closes it once it is done.
    func closeIdleTabs(keeping shown: Set<ChatTab.ID>) {
        for tab in tabs where !shown.contains(tab.id) && isIdle(tab.id) {
            closeTab(tab.id)
        }
    }

    /// A window's navigation changed: `shown` are the chats its stacks hold, `onScreen` the one on
    /// top of its tab in front (`nil` on a list, or on a tab without chats). That chat is selected
    /// and read, and its notices go; idle ones no window holds close. With none on screen no tab
    /// is selected, so a sudo or secret prompt waiting in a chat the owner left does not hold back
    /// the list's menus and sheets (`opensSheetsNow`): the prompt shows again when its chat opens.
    /// Each window reports under its own `window`, so one window never closes or hides the chat
    /// another shows.
    func showingChats(
        _ shown: Set<ChatTab.ID>,
        onScreen: ChatTab.ID? = nil,
        workspaceOnScreen: ChatTab.ID? = nil,
        window: String = ""
    ) {
        let cameOnScreen = !followsNavigation || chatOnScreen != onScreen
        followsNavigation = true
        chatOnScreen = onScreen
        windowChats[window] = WindowChats(shown: shown, onScreen: onScreen, workspaceOnScreen: workspaceOnScreen)
        recordWindowActivation(window)
        drainPendingRegistration(into: window)
        // Selected before the others close: closing the selected tab would select the next one, a
        // chat nobody sees.
        if selectedTabId != onScreen {
            select(onScreen)
        } else if cameOnScreen {
            // Selected already (its view appeared before the navigation said so): read it now.
            markRead(selectedTab)
        }
        closeIdleTabs(keeping: windowChats.values.reduce(into: Set()) { $0.formUnion($1.shown) })
        syncModalQueue()
        syncPreviewActivity(reconcileNow: true)
    }

    /// A window closed: close idle tabs only it held, discard its window-scoped modals/cover,
    /// and transfer its active and queued global/session requests in order to the most recently
    /// active surviving window (or back to `pendingRegistrationModals` if no window survives).
    func windowClosed(_ window: String) {
        markWindowClosed(window)
        cancelUnmountedCoverDismissFallback(window: window)
        let removedChats = windowChats.removeValue(forKey: window) != nil
        windowActivationOrder.removeAll { $0 == window }
        let closedState = windowModals.removeValue(forKey: window)

        runAllModalTeardowns(forWindow: window)
        if let closedState {
            transferClosingWindowModals(closedState)
        }
        clearPendingP2pLinks(forWindow: window)

        if removedChats {
            closeIdleTabs(keeping: windowChats.values.reduce(into: Set()) { $0.formUnion($1.shown) })
        }

        syncGroupsCoverMirror()

        if removedChats || closedState != nil {
            syncModalQueue()
        }
        syncPreviewActivity(reconcileNow: true)
        unregisterKanbanWindow(window)
    }

    /// `ref` is on screen: a chat some window's navigation shows. A prompt there neither notifies
    /// (while the app is active) nor shows the in-app banner. Until the navigation has said what it
    /// shows, the selected and split tabs count, as on the Mac.
    func isOnScreen(_ ref: SessionRef) -> Bool {
        guard followsNavigation else { return selectedTab?.ref == ref || splitTab?.ref == ref }
        return windowChats.values.contains { $0.onScreen.flatMap { tab($0)?.ref } == ref }
    }

    /// Whether `ref`'s Workspace screen is currently on top of any window's navigation stack (D5).
    func isWorkspaceOnScreen(_ ref: SessionRef) -> Bool {
        guard followsNavigation else { return false }
        return windowChats.values.contains { $0.workspaceOnScreen.flatMap { tab($0)?.ref } == ref }
    }

    /// Whether `ref` is currently on screen in `window`.
    func isOnScreen(_ ref: SessionRef, inWindow window: String) -> Bool {
        guard followsNavigation else { return selectedTab?.ref == ref || splitTab?.ref == ref }
        guard let chat = windowChats[window]?.onScreen else { return false }
        return tab(chat)?.ref == ref
    }
}

extension HermesAppModel {
    /// What one window's navigation holds and shows (`showingChats`).
    struct WindowChats {
        var shown: Set<ChatTab.ID>
        var onScreen: ChatTab.ID?
        var workspaceOnScreen: ChatTab.ID? = nil
    }
}

/// How the phone's stacks show a screen (`ShownChats.push`): back to it when the stack holds it
/// already, so a chat never shows twice (a notice for a chat under its own workspace, another chat
/// at work further down the stack); on top otherwise.
enum ScreenStack {
    static func showing<Screen: Equatable>(_ screen: Screen, on path: [Screen]) -> [Screen] {
        guard let index = path.lastIndex(of: screen) else { return path + [screen] }
        return Array(path[...index])
    }
}

/// Tracks a `WindowGroup` window's `UISceneSession.persistentIdentifier` so only a real
/// `UIScene.didDisconnectNotification` for that exact scene session triggers `windowClosed(_:)`
/// (at most once per attached session). Transient view disappearances (such as `RootView.onDisappear`
/// when presenting Bot Screen's `.fullScreenCover`) never disconnect the scene and must never close
/// the window or transfer its modal queue.
struct SceneSessionDisconnectTracker: Equatable, Sendable {
    private(set) var sessionId: String?
    private(set) var didDisconnect = false

    mutating func attach(sessionId: String) {
        guard !sessionId.isEmpty, self.sessionId != sessionId else { return }
        self.sessionId = sessionId
        didDisconnect = false
    }

    /// Returns `true` iff `disconnectedSessionId` matches the attached scene session and has not
    /// already been reported disconnected.
    mutating func shouldClose(forDisconnectedSession disconnectedSessionId: String?) -> Bool {
        guard let sessionId, let disconnectedSessionId,
              disconnectedSessionId == sessionId, !didDisconnect else {
            return false
        }
        didDisconnect = true
        return true
    }
}
