import Foundation
import HermesCore

/// What the phone's navigation does after a palette row or a keyboard shortcut, besides pushing a
/// chat left in `chatToShow`: bring the Settings tab forward, or go back from the chat on screen.
enum PaletteNavigation: Equatable, Sendable {
    case showSettings
    case closeChat
}

/// The hardware-keyboard shortcuts (the Android plan's §4.6, with ⌘ for Ctrl), as the Mac's menus
/// had them. The split (⌘\) and the workspace rail (⌥⌘I) wait for their screens.
enum HardwareShortcut: String, CaseIterable, Sendable {
    /// ⌘N: a new chat on the focused gateway.
    case newChat
    /// ⌘W: the palette or the switcher while one is open, else the chat on screen.
    case close
    /// ⌘K.
    case commandPalette
    /// ⇧⌘K.
    case gatewaySwitcher
    /// ⌘.: stop the turn of the chat on screen.
    case stop
    /// ⌘R: read every connected gateway's chats again.
    case refresh
    /// ⇧⌘R: reconnect the focused gateway.
    case reconnect
    /// ⌘,
    case settings

    /// Its name where iPadOS lists the shortcuts (while ⌘ is held).
    var title: String {
        switch self {
        case .newChat: "New Chat"
        case .close: "Close"
        case .commandPalette: "Command Palette"
        case .gatewaySwitcher: "Switch Gateway"
        case .stop: "Stop"
        case .refresh: "Refresh Chats"
        case .reconnect: "Reconnect Gateway"
        case .settings: "Settings"
        }
    }
}

/// The row the keyboard highlights in the palette and the switcher: Return runs it, ↑ and ↓ move it.
enum PaletteHighlight {
    /// At most this many rows show at once, as on the Mac and Android (`items.prefix(60)`).
    static let rowLimit = 60

    /// `current` while it is still a row, else the first row.
    static func resolved(_ ids: [String], _ current: String?) -> String? {
        if let current, ids.contains(current) { return current }
        return ids.first
    }

    /// The row `delta` rows from `current`, held to the list. From no row, ↓ gives the first and ↑
    /// the last (Android's `moved`).
    static func moved(_ ids: [String], from current: String?, by delta: Int) -> String? {
        guard !ids.isEmpty else { return current }
        let index = current.flatMap { ids.firstIndex(of: $0) } ?? (delta > 0 ? -1 : ids.count)
        return ids[min(max(index + delta, 0), ids.count - 1)]
    }
}

extension HermesAppModel.ConnectionState {
    /// The state in a word or two, for the switcher's rows.
    var shortLabel: String {
        switch self {
        case .connected: "Connected"
        case .connecting: "Connecting…"
        case .reconnecting: "Reconnecting…"
        case .failed: "Failed"
        case .disconnected: "Not connected"
        }
    }
}

/// I6: the command palette (⌘K) and the gateway switcher (⇧⌘K) on the phone, the hardware-keyboard
/// shortcuts, and the slash actions that make a chat. The rows are the Mac's (`paletteItems()`),
/// less what the phone has no screen for yet. A row that makes or opens a chat leaves it in
/// `chatToShow` for the navigation to push, as a tapped notice does.
extension HermesAppModel {
    // MARK: - Showing

    /// Nothing the palette would sit under or take the keyboard from: a sudo or secret prompt or a
    /// file on screen, a question, or one of the app's sheets.
    var canPresentPalette: Bool {
        presentedSecureInput == nil && rail.openFile == nil && sshPrompts.isEmpty
            && pendingConfirmation == nil && renameRequest == nil && modelConfirmation == nil && lastError == nil
            && projectEditor == nil && projectFolders == nil && repoReview == nil
    }

    /// Open the palette (one of the two at a time).
    func presentCommandPalette() {
        guard canPresentPalette else { return }
        if isGatewaySwitcherPresented { isGatewaySwitcherPresented = false }
        isCommandPalettePresented = true
    }

    /// Open the gateway switcher, once there is a gateway to switch to.
    func presentGatewaySwitcher() {
        guard !gateways.isEmpty, canPresentPalette else { return }
        if isCommandPalettePresented { isCommandPalettePresented = false }
        isGatewaySwitcherPresented = true
    }

    func dismissPalette() {
        if isCommandPalettePresented { isCommandPalettePresented = false }
        if isGatewaySwitcherPresented { isGatewaySwitcherPresented = false }
    }

    // MARK: - Rows

    /// The palette's rows on the phone: the Mac's in the phone's words, less what it has no screen
    /// for, and New Chat only while there is a gateway to start one on.
    func phonePaletteItems() -> [PaletteItem] {
        paletteItems().compactMap { item -> PaletteItem? in
            guard Self.phoneOffers(item.action) else { return nil }
            if case .newSession = item.action, activeGateway == nil { return nil }
            guard let title = Self.chatWording[item.id] else { return item }
            return PaletteItem(id: item.id, title: title, subtitle: item.subtitle, systemImage: item.systemImage, action: item.action)
        }
    }

    /// Whether the phone has a screen for `action`. Settings' panes route to their screens in
    /// Settings; Bots, Capabilities, Command Center, session import and the Star Map come with
    /// their phases; the split and the Mac's floating windows have no phone form.
    static func phoneOffers(_ action: PaletteItem.Action) -> Bool {
        switch action {
        case .newSession, .focusGateway, .switchGateway, .reconnect, .setPaused, .openSession, .insertCommand, .stop,
             .openSettings, .openSettingsPane, .renameSession, .branchSession, .compressSession, .undoTurn,
             .archiveSession, .deleteSession, .newProject, .newBot:
            return true
        case .openCapabilities, .openCommandCenter, .openSessionImport,
             .openStarmap, .toggleSplit, .openQuickEntry, .openHud:
            return false
        }
    }

    /// The phone says "chat" where the Mac said "session".
    private static let chatWording = [
        "new": "New Chat", "rename": "Rename Chat…", "branch": "Branch Chat",
        "archive": "Archive Chat", "delete": "Delete Chat…",
    ]

    /// Run a palette row; the palette closes first. A chat the row makes or opens is left in
    /// `chatToShow`; Settings comes back for the navigation to bring forward.
    @discardableResult
    func runPaletteItem(_ action: PaletteItem.Action) -> PaletteNavigation? {
        switch action {
        case .openSettings:
            dismissPalette()
            return .showSettings
        case .openSettingsPane(let pane):
            // Settings comes back and pushes the pane (`settings.paneDeepLink`).
            dismissPalette()
            openSettingsPane(pane)
            settings.paneDeepLink = pane
            return .showSettings
        case .newSession(let gatewayId):
            dismissPalette()
            if let id = gatewayId ?? activeGateway?.id { showOnPhone(startChat(gatewayId: id)) }
        case let .openSession(ref, profile, title):
            dismissPalette()
            showOnPhone(openChat(ref, profile: profile, title: title))
        case .insertCommand(let name):
            dismissPalette()
            // A list has no message box: the command starts a chat on the gateway it came from.
            if focusedTabId == nil, let id = activeGateway?.id { showOnPhone(startChat(gatewayId: id)) }
            insertIntoComposer(name + " ")
        case .reconnect(let id):
            dismissPalette()
            if isGatewaySignedOutPassword(id) {
                presentGatewayEditor(.edit(gatewayId: id))
            } else {
                // Chosen on screen, so an SSH gateway may ask about its host key or passphrase.
                _ = startConnectTask(gatewayId: id, interactive: true)
            }
        case let .setPaused(id, paused):
            dismissPalette()
            toggleGatewayPaused(id: id, paused: paused)
        case .focusGateway(let id):
            focusGateway(id)
        case .branchSession:
            dismissPalette()
            if let t = focusedTarget { Task { await branchAndShow(t) } }
        case .switchGateway, .stop, .renameSession, .compressSession, .undoTurn, .archiveSession,
             .deleteSession, .newProject:
            // As on the Mac: Compress, Undo and Delete only ask (`requestConfirmation`).
            perform(action)
        case .newBot:
            // The Bots tab's create sheet (I7), not the Mac's palette path.
            dismissPalette()
            requestNewBot()
        case .openCapabilities, .openCommandCenter, .openSessionImport,
             .openStarmap, .toggleSplit, .openQuickEntry, .openHud:
            // Not offered here (`phoneOffers`).
            dismissPalette()
        }
        return nil
    }

    // MARK: - Gateway switcher

    /// The switcher's gateways: those whose name, address or operator holds `query`.
    func switcherGateways(matching query: String) -> [GatewayConfig] {
        let typed = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !typed.isEmpty else { return gateways }
        return gateways.filter { gateway in
            [gateway.name, gateway.addressSummary, gateway.operatorName].contains { $0.lowercased().contains(typed) }
        }
    }

    /// Focus `id` from the switcher or the palette, so new chats go there (`selectGateway` also
    /// dials it when it is down). Nothing else on the phone shows the change, so a notice says it.
    func focusGateway(_ id: String) {
        dismissPalette()
        guard let gateway = gateway(id) else { return }
        let before = activeGateway?.id
        selectGateway(id: id)
        if before != id, activeGateway?.id == id {
            lastNotice = gateway.paused
                ? "Focused “\(gateway.name)” (paused)."
                : "Focused “\(gateway.name)”. New chats start there."
        }
    }

    // MARK: - Keyboard

    /// Whether `shortcut` has something to do now; one that has not leaves its key to iOS.
    func canRunShortcut(_ shortcut: HardwareShortcut) -> Bool {
        switch shortcut {
        case .newChat: activeGateway.map { !$0.paused } == true
        case .reconnect: activeGateway.map { !$0.paused && !$0.isSignedOutPassword } == true
        // On the phone the selected tab is the chat on screen (`showingChats`).
        case .close: isCommandPalettePresented || isGatewaySwitcherPresented || selectedTabId != nil
        case .commandPalette: canPresentPalette
        case .gatewaySwitcher: !gateways.isEmpty && canPresentPalette
        case .stop: focusedIsRunning
        case .refresh: gateways.contains { isConnected($0.id) }
        case .settings: true
        }
    }

    /// Run `shortcut`; what the navigation does next comes back, as for a palette row.
    @discardableResult
    func runShortcut(_ shortcut: HardwareShortcut) -> PaletteNavigation? {
        switch shortcut {
        case .newChat:
            dismissPalette()
            if let id = activeGateway?.id { showOnPhone(startChat(gatewayId: id)) }
        case .close:
            if isCommandPalettePresented || isGatewaySwitcherPresented {
                dismissPalette()
            } else if selectedTabId != nil {
                return .closeChat
            }
        case .commandPalette:
            presentCommandPalette()
        case .gatewaySwitcher:
            presentGatewaySwitcher()
        case .stop:
            Task { await interruptFocused() }
        case .refresh:
            Task { await refreshAllSidebars() }
        case .reconnect:
            Task { await reconnect() }
        case .settings:
            dismissPalette()
            return .showSettings
        }
        return nil
    }

    // MARK: - Chats the phone shows

    /// Leave `tabId` for the phone's navigation to push on the list tab in front (or on Chats), as a
    /// tapped notice does (`RootView`).
    func showOnPhone(_ tabId: ChatTab.ID?) {
        guard let tabId, tab(tabId) != nil else { return }
        chatToShow = tabId
    }

    /// Branch `t` and show the branch, which opens as a new chat (the palette's Branch Chat, `/branch`).
    func branchAndShow(_ t: SessionTarget) async {
        let before = selectedTabId
        await branch(t)
        if let branched = selectedTabId, branched != before, tab(branched)?.ref != t.ref {
            showOnPhone(branched)
        }
    }
}
