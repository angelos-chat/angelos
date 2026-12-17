import Foundation
import HermesCore

// MARK: - Root Tab Restoration & Routing

/// The top-level tabs of the iOS app. `Bots` is no longer a visible tab; any persisted `"bots"`
/// value recovers to `.chats` (`RootTabKind.recover(persistedRawValue:)`).
enum RootTabKind: String, Codable, CaseIterable, Hashable, Sendable {
    case chats
    case projects
    case telegram
    case kanban
    case settings

    static let chatsStack = "chats"

    /// The id of the tab's `ChatStack` (`ChatsView`, `ProjectsView`, `MessagingView`), or `nil`
    /// for tabs that do not push chats (`kanban`, `settings`).
    var stack: String? {
        switch self {
        case .chats: Self.chatsStack
        case .projects: "projects"
        case .telegram: "telegram"
        case .kanban, .settings: nil
        }
    }

    /// Recovers a persisted tab identifier, mapping `"bots"` (case-insensitive) and unknown
    /// values to `.chats`.
    static func recover(persistedRawValue: String?) -> RootTabKind {
        guard let raw = persistedRawValue?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
              !raw.isEmpty
        else { return .chats }
        if raw == "bots" { return .chats }
        return RootTabKind(rawValue: raw) ?? .chats
    }

    /// When Kanban is hidden while selected, return to `.chats`; otherwise keep `selected`.
    static func tabAfterKanbanVisibilityChange(selected: RootTabKind, kanbanShown: Bool) -> RootTabKind {
        if selected == .kanban && !kanbanShown { return .chats }
        return selected
    }

    /// Resolves which tab and stack should receive a programmatic chat or workspace push.
    static func targetStackForChatPush(from currentTab: RootTabKind) -> (tab: RootTabKind, stack: String) {
        if let stack = currentTab.stack {
            return (currentTab, stack)
        }
        return (.chats, Self.chatsStack)
    }
}

// MARK: - Bot Row Status & Projection

// A bot's live state (`BotRowStatus`), its ring (`BotRingKind`), which bots the row shows and the
// bot-mark colours (`BotMarkPalette`) are the shared core's (`core/src/design`), so the three apps
// agree. The words stay here.

extension BotRowStatus {
    /// Whether the bot's name is highlighted (`AppTheme.text` + medium weight).
    var isHot: Bool { botRowIsHot(status: self) }

    /// Outer ring precedence: `needsYou > open > none`.
    /// `needsYou` also renders a `?` pill and `unread` renders a top-right cut-out dot, so
    /// combined states remain distinguishable without relying on color alone.
    var ringKind: BotRingKind { botRowRingKind(status: self) }

    /// The face for this state. Inactivity never changes it: an idle bot keeps the centred,
    /// alert "neutral" pose (looking at you), however long it has been.
    func faceExpression(done: Bool) -> String {
        if needsYou { return "confused" }
        if working { return "attentive" }
        if error { return "sad" }
        if done { return "happy" }
        if unread { return "excited" }
        return "neutral"
    }

    /// Non-color accessibility summary for VoiceOver.
    var accessibilitySummary: String? {
        var parts: [String] = []
        if working { parts.append("Working") }
        if needsYou { parts.append("Needs your attention") }
        if unread { parts.append("Unread") }
        if open { parts.append("Selected") }
        return parts.isEmpty ? nil : parts.joined(separator: ", ")
    }
}

/// Gateway-qualified item model for a bot in the Chats horizontal row.
struct BotRowItem: Identifiable, Equatable, Sendable {
    /// Gateway-qualified ID (`"\(gatewayId)::\(profileName)"`).
    let id: String
    let bot: RosterBot
    let displayName: String
    let status: BotRowStatus
    /// The ring (5 pt outside the 60 pt ball) and the name's highlight, worked out with the status
    /// so the row's views read them without asking the core while they draw.
    let ringKind: BotRingKind
    let isHot: Bool
    let appearance: BotAppearance
    let isStockDefault: Bool
    let hasAvatar: Bool
}

enum BotRowProjection {
    /// The core's projection (`visibleBotRowBots`): unreachable twins dropped as the old Bots pane
    /// did, `BotRules.ordered` (pinned first, then last activity, stable ties), hidden bots out,
    /// scoped to `listedGatewayIds`. Status flags never reorder items.
    static func visibleBots(from roster: [RosterBot], listedGatewayIds: Set<String>) -> [RosterBot] {
        visibleBotRowBots(roster: roster, listedGatewayIds: Array(listedGatewayIds))
    }

    /// The row is absent when there are no bots other than the non-custom default bot.
    /// It is shown whenever there is at least one non-default visible bot or a customised default bot.
    static func shouldShowRow(visibleBots: [RosterBot]) -> Bool {
        shouldShowBotRow(visibleBots: visibleBots)
    }

    /// Builds ordered `BotRowItem` values for the Chats horizontal row.
    static func buildItems(
        roster: [RosterBot],
        listedGatewayIds: Set<String>,
        activeGatewayId: String?,
        statusFor: (RosterBot) -> BotRowStatus
    ) -> [BotRowItem] {
        visibleBots(from: roster, listedGatewayIds: listedGatewayIds).map { bot in
            let status = statusFor(bot)
            return BotRowItem(
                id: bot.id,
                bot: bot,
                displayName: BotRules.displayName(bot, remote: bot.gatewayId != activeGatewayId),
                status: status,
                ringKind: status.ringKind,
                isHot: status.isHot,
                appearance: BotRules.appearance(bot),
                isStockDefault: isStockDefault(bot),
                hasAvatar: bot.profile.hasAvatar
            )
        }
    }

    /// Whether `bot` is the uncustomised default bot (uses theme colours).
    static func isStockDefault(_ bot: RosterBot) -> Bool {
        isStockDefaultBot(bot: bot)
    }
}

// MARK: - Bot Mark Palette

extension BotMarkPalette {
    /// The mark's colours (`0xRRGGBB`), silhouette and gaze for `appearance`; the stock
    /// default bot uses text and window colours. Resolve it when the look changes, not per draw.
    static func resolve(appearance: BotAppearance, isStockDefault: Bool) -> BotMarkPalette {
        botMarkPalette(appearance: appearance, stockDefault: isStockDefault)
    }
}
