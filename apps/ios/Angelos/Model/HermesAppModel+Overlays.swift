import Foundation
import HermesCore

enum OverlayWindowId {
    static let quickEntry = "quick-entry"
    static let hud = "hermes-hud"
}

enum QuickEntryTarget: Hashable, Sendable {
    case focusedTab
    case newSession
    case session(SessionRef, profile: String, title: String)

    var id: String {
        switch self {
        case .focusedTab: "focused"
        case .newSession: "new"
        case let .session(ref, profile, _): "session::\(ref.gatewayId)::\(ref.sessionId)::\(profile)"
        }
    }
}

struct QuickEntryTargetOption: Identifiable, Hashable, Sendable {
    let target: QuickEntryTarget
    let label: String

    var id: String { target.id }
}

/// Spotlight-like prompt overlay (`electron/quick-entry.ts`, `app/quick-entry/quick-entry-app.tsx`).
struct QuickEntryState: Sendable {
    var isOpen = false
    var draft = ""
    var selectedTargetId = QuickEntryTarget.focusedTab.id
    var submitting = false
    var error: String?
}

/// Floating spotlight/HUD state (`app/hud/hud-shell.tsx`: band collapses after inactivity unless
/// running, in the `HUD_RECENT_HOLD_MS` grace window, awaiting user input, focused, or pinned via
/// Game Overlay Mode).
struct HudState: Sendable {
    static let defaultHoldDuration: Duration = .milliseconds(1100)

    var isOpen = false
    var gameOverlayMode = false
    var focusedComposer = false
    var recentActivity = false
    var graceHold = false
    var holdDuration: Duration = defaultHoldDuration
}

struct MenuBarSummary: Equatable, Sendable {
    let connectedCount: Int
    let totalGateways: Int
    let runningCount: Int
    let pendingPromptCount: Int
    let recentSessions: [MenuBarSessionItem]

    var statusLine: String {
        if totalGateways == 0 { return "No gateways configured" }
        var parts = ["\(connectedCount)/\(totalGateways) connected"]
        if runningCount > 0 { parts.append("\(runningCount) running") }
        if pendingPromptCount > 0 { parts.append("\(pendingPromptCount) awaiting input") }
        return parts.joined(separator: " · ")
    }
}

struct MenuBarSessionItem: Identifiable, Equatable, Sendable {
    let ref: SessionRef
    let profile: String
    let title: String
    let isRunning: Bool
    let updatedAt: UInt64

    var id: String { "\(ref.gatewayId)::\(ref.sessionId)" }
}

final class HudTasks {
    var recentTimer: Task<Void, Never>?
    var graceTimer: Task<Void, Never>?
    var recentToken: UInt64 = 0
    var graceToken: UInt64 = 0

    func cancelAll() {
        recentTimer?.cancel()
        graceTimer?.cancel()
        recentTimer = nil
        graceTimer = nil
    }
}

extension HermesAppModel {
    // MARK: - Menu Bar Summary

    var menuBarIconName: String {
        if gateways.contains(where: { isConnected($0.id) }) {
            let pending = sessionMarks.values.reduce(0) { $0 + $1.pendingRequests }
            if pending > 0 { return "bubble.left.and.exclamationmark.bubble.right.fill" }
            if sessionMarks.values.contains(where: \.isRunning) { return "sparkles" }
            return "terminal.fill"
        }
        return "bolt.slash"
    }

    var menuBarSummary: MenuBarSummary {
        let connected = gateways.filter { isConnected($0.id) }.count
        let running = sessionMarks.values.filter(\.isRunning).count
        let pending = sessionMarks.values.reduce(0) { $0 + $1.pendingRequests }

        var byId: [SessionRef: MenuBarSessionItem] = [:]
        for gateway in gateways where isConnected(gateway.id) {
            for profileSlice in sidebar[gateway.id] ?? [] {
                for row in profileSlice.sessions {
                    let ref = SessionRef(gatewayId: gateway.id, sessionId: row.sessionId)
                    let label = (row.title?.trimmingCharacters(in: .whitespacesAndNewlines)).flatMap { $0.isEmpty ? nil : $0 } ?? row.sessionId
                    let stamp = row.updatedAt ?? row.startedAt ?? 0
                    byId[ref] = MenuBarSessionItem(
                        ref: ref,
                        profile: row.profile.isEmpty ? profileSlice.profile.name : row.profile,
                        title: label,
                        isRunning: row.running || (sessionMarks[ref]?.isRunning ?? false),
                        updatedAt: stamp
                    )
                }
            }
        }
        let recent = Array(byId.values.sorted { a, b in a.updatedAt > b.updatedAt }.prefix(6))
        return MenuBarSummary(
            connectedCount: connected,
            totalGateways: gateways.count,
            runningCount: running,
            pendingPromptCount: pending,
            recentSessions: recent
        )
    }

    // MARK: - Quick Entry

    var quickEntryHasConnectedTarget: Bool {
        gateways.contains { isConnected($0.id) }
    }

    var quickEntryTargetOptions: [QuickEntryTargetOption] {
        var options: [QuickEntryTargetOption] = []
        if let tab = focusedTab {
            let label: String
            if let ref = tab.ref {
                label = "Focused: \(title(for: ref, fallback: nil))"
            } else {
                label = "Focused: New Tab"
            }
            options.append(QuickEntryTargetOption(target: .focusedTab, label: label))
        } else {
            options.append(QuickEntryTargetOption(target: .focusedTab, label: "Current Session"))
        }
        options.append(QuickEntryTargetOption(target: .newSession, label: "New Session"))
        for item in menuBarSummary.recentSessions {
            options.append(QuickEntryTargetOption(target: .session(item.ref, profile: item.profile, title: item.title), label: item.title))
        }
        return options
    }

    func openQuickEntry() {
        quickEntry.error = nil
        quickEntry.isOpen = true
    }

    func closeQuickEntry() {
        // Keeps `draft` across hide/dismiss, matching `electron/quick-entry.ts`.
        quickEntry.isOpen = false
        quickEntry.error = nil
    }

    func selectQuickEntryTarget(_ id: String) {
        quickEntry.selectedTargetId = id
        quickEntry.error = nil
    }

    func submitQuickEntry() async {
        let trimmed = quickEntry.draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }

        let target = quickEntryTargetOptions.first { $0.id == quickEntry.selectedTargetId }?.target ?? .focusedTab
        let resolvedTabId: ChatTab.ID?
        switch target {
        case .focusedTab:
            if let current = focusedTab, isConnected(current.gatewayId) {
                resolvedTabId = current.id
            } else if let connectedGw = gateways.first(where: { isConnected($0.id) }) {
                newSession(gatewayId: connectedGw.id)
                resolvedTabId = focusedTab?.id
            } else {
                resolvedTabId = nil
            }
        case .newSession:
            let preferredGwId = focusedTab.flatMap { isConnected($0.gatewayId) ? $0.gatewayId : nil }
                ?? gateways.first(where: { isConnected($0.id) })?.id
            guard let gwId = preferredGwId else {
                quickEntry.error = "No gateway is connected. Reconnect in the main window first."
                return
            }
            newSession(gatewayId: gwId)
            resolvedTabId = focusedTab?.id
        case let .session(ref, profile, sessionTitle):
            guard isConnected(ref.gatewayId) else {
                quickEntry.error = "The target gateway is disconnected."
                return
            }
            openSession(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile, title: sessionTitle)
            resolvedTabId = tabs.first { $0.ref == ref }?.id
        }

        guard let tabId = resolvedTabId else {
            quickEntry.error = "No gateway is connected. Reconnect in the main window first."
            return
        }

        quickEntry.submitting = true
        defer { quickEntry.submitting = false }
        quickEntry.draft = ""
        quickEntry.error = nil
        quickEntry.isOpen = false
        await submit(trimmed, in: tabId)
    }

    // MARK: - HUD (`app/hud/hud-shell.tsx`)

    var hudFocusedAwaitingInput: Bool {
        guard let ref = focusedTab?.ref else { return false }
        return (sessionMarks[ref]?.pendingRequests ?? 0) > 0
    }

    var hudBandVisible: Bool {
        hud.gameOverlayMode
            || hud.focusedComposer
            || hud.recentActivity
            || hud.graceHold
            || focusedIsRunning
            || hudFocusedAwaitingInput
    }

    func openHud() {
        hud.isOpen = true
        if focusedTab == nil, let gw = gateways.first(where: { isConnected($0.id) }) {
            newSession(gatewayId: gw.id)
        }
        bumpHudActivity()
    }

    func closeHud() {
        hud.isOpen = false
        hud.focusedComposer = false
        hud.recentActivity = false
        hud.graceHold = false
        hudTasks.cancelAll()
    }

    func setHudGameOverlayMode(_ enabled: Bool) {
        hud.gameOverlayMode = enabled
    }

    func setHudComposerFocus(_ focused: Bool) {
        hud.focusedComposer = focused
        if focused {
            bumpHudActivity()
        }
    }

    func bumpHudActivity() {
        guard hud.isOpen else { return }
        hud.recentActivity = true
        hudTasks.recentToken &+= 1
        let token = hudTasks.recentToken
        let delay = hud.holdDuration
        hudTasks.recentTimer?.cancel()
        hudTasks.recentTimer = Task { @MainActor [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled, let self, self.hudTasks.recentToken == token else { return }
            self.hud.recentActivity = false
        }
    }

    func hudObserveSessionEvent(ref: SessionRef, wasRunning: Bool, nowRunning: Bool, event: SessionEvent) {
        guard hud.isOpen, focusedTab?.ref == ref else { return }
        if wasRunning != nowRunning {
            if nowRunning {
                hudTasks.graceTimer?.cancel()
                hud.graceHold = true
            } else {
                // Falling edge: keep transcript visible through `HUD_RECENT_HOLD_MS` (`hud-shell.tsx:166`).
                hud.graceHold = true
                hudTasks.graceToken &+= 1
                let token = hudTasks.graceToken
                let delay = hud.holdDuration
                hudTasks.graceTimer?.cancel()
                hudTasks.graceTimer = Task { @MainActor [weak self] in
                    try? await Task.sleep(for: delay)
                    guard !Task.isCancelled, let self, self.hudTasks.graceToken == token else { return }
                    self.hud.graceHold = false
                }
            }
        }
        if Self.isActivity(event) {
            bumpHudActivity()
        }
    }
}
