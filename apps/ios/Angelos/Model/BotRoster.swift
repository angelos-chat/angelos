import Foundation
import HermesCore

/// Hermes Bots' client-side rules, ported from desktop's bundled `plugins/hermes-bots` (upstream
/// `bba2061988e`): the roster union across every connected gateway, the @handle and display name a
/// bot goes by, `@mention` completion and resolution, the composer middleware, the roster order,
/// the avatar look kept in `ui_meta`, and the SOUL a new bot is born with. The rules live in the
/// core (`core/src/bots.rs`); `BotRules` only adapts this app's types to them. The model drives
/// them (`HermesAppModel+Bots.swift`).
///
/// "A bot = an agent profile" (`plugin.tsx:2-8`): a roster row (`RosterBot`) is one profile on one
/// gateway.
extension RosterBot: Identifiable {
    /// `botRosterKey` (`data.ts:1545-1547`): `connection::profile`, unique across gateways.
    public var id: String { "\(gatewayId)::\(profile.name)" }
    var scope: ProfileScope { ProfileScope(gatewayId: gatewayId, profile: profile.name) }
    var name: String { profile.name }
    var meta: BotMeta? { profile.botMeta }
    var isHidden: Bool { meta?.hidden == true }
    var isPinned: Bool { meta?.pinned == true }
    /// The primary profile, by name (it cannot be deleted).
    var isDefault: Bool { profile.name.trimmingCharacters(in: .whitespaces).lowercased() == "default" }

    /// The chat's two identities (`canonical-chat.ts:97-108`): the durable registry row and the
    /// compression-lineage tip on screen.
    var canonicalIds: [String] {
        [profile.canonicalSession?.id, profile.canonicalSession?.resolvedId].compactMap { $0 }.filter { !$0.isEmpty }
    }

    /// The bot's canonical "Bot Chat" session; regular human-facing sessions (`lastSession`)
    /// belong to Sessions mode and must not appear as activity on unused bots such as `@hermes`.
    var activitySession: BotSession? { profile.canonicalSession }
    var faceActivityMs: Int64 {
        let ms = max(meta?.created ?? 0, (activitySession?.lastActive ?? 0) * 1000)
        return ms.isFinite && ms > 0 && ms < Double(Int64.max) ? Int64(ms) : 0
    }
}

extension BotRosterSection: Identifiable {}

extension BotAppearance {
    var rgb: (Double, Double, Double) { (r, g, b) }
}

enum BotRules {
    /// `PRIMARY_AVATAR_COLOR` (`avatar.tsx:1130-1131`).
    static var primaryColorHex: String { botPrimaryColorHex() }
    /// The kickoff a brand-new bot is born with (`i18n.ts:234` `bot.kickoff`).
    static var kickoffText: String { botKickoffText() }
    /// `chat-empty.tsx` / `i18n.ts:233` `bot.chatEmpty`.
    static var chatEmptyText: String { botChatEmptyText() }
    /// The palette item's hint (`plugin.tsx:738-752`, `i18n.ts:219` `bot.createFirstHint`).
    static var createFirstHint: String { botCreateFirstHint() }
    /// Desktop's notice for a rerouted `/new` (`plugin.tsx:791-797`).
    static var neverResetsNotice: String { botNeverResetsNotice() }

    // MARK: - Roster

    /// The union of every gateway's `profiles.list`, one row per profile; rows of a gateway not
    /// connected now are kept unreachable.
    static func union(_ rosters: [(gatewayId: String, gatewayName: String, profiles: [ProfileSummary], reachable: Bool)]) -> [RosterBot] {
        botRosterUnion(rosters: rosters.map {
            BotGatewayRosterInput(gatewayId: $0.gatewayId, gatewayName: $0.gatewayName, profiles: $0.profiles, reachable: $0.reachable)
        })
    }

    /// An unreachable copy of a name some reachable gateway also lists is not drawn twice.
    static func preferReachable(_ bots: [RosterBot]) -> [RosterBot] { botRosterPreferReachable(bots: bots) }

    /// Pinned first, then the most recent activity; ties keep the listed order.
    static func ordered(_ bots: [RosterBot]) -> [RosterBot] { botRosterOrdered(bots: bots) }

    /// The pane's sections: one per gateway (in `gateways` order) when more than one is listed.
    static func sections(_ bots: [RosterBot], gateways: [(id: String, name: String)]) -> [BotRosterSection] {
        botRosterSections(bots: bots, gateways: gateways.map { BotGatewayOption(id: $0.id, name: $0.name) })
    }

    /// Search narrows, never re-ranks.
    static func filter(_ bots: [RosterBot], query: String, focusedGatewayId: String?) -> [RosterBot] {
        botRosterFilter(bots: bots, query: query, focusedGatewayId: focusedGatewayId)
    }

    // MARK: - Names

    static func handle(name: String, hermesHandleTaken: Bool) -> String {
        botHandle(name: name, hermesHandleTaken: hermesHandleTaken)
    }

    static func handle(_ bot: RosterBot) -> String { botHandleForBot(bot: bot) }

    static func subtitle(_ bot: RosterBot) -> String { botSubtitle(bot: bot) }

    static func displayName(_ bot: RosterBot, remote: Bool) -> String { botDisplayName(bot: bot, remote: remote) }

    static func titleCase(_ text: String) -> String { botTitleCase(text: text) }

    static func mentionNameForms(_ value: String?) -> [String] { botMentionNameForms(value: value) }

    static func mentionTag(_ bot: RosterBot) -> String { botMentionTag(bot: bot) }

    /// The bot the composer's own chat belongs to (a bot does not `@` itself).
    static func isActive(_ bot: RosterBot, live: ProfileScope?) -> Bool {
        botIsActive(bot: bot, liveGatewayId: live?.gatewayId, liveProfile: live?.profile)
    }

    // MARK: - Mentions

    static func mentionCompletions(query: String, roster: [RosterBot], live: ProfileScope?) -> [BotMentionItem] {
        botMentionCompletions(query: query, roster: roster, liveGatewayId: live?.gatewayId, liveProfile: live?.profile)
    }

    static func resolveMentions(_ text: String, roster: [RosterBot], live: ProfileScope?) -> [RosterBot] {
        botResolveMentions(text: text, roster: roster, liveGatewayId: live?.gatewayId, liveProfile: live?.profile)
    }

    static func mentionNote(_ bots: [RosterBot]) -> String { botMentionNote(bots: bots) }

    /// The composer middleware over one draft; `nil` passes the draft through untouched.
    static func middleware(_ text: String, roster: [RosterBot], live: ProfileScope?, onCanonicalChat: Bool) -> (text: String, compacted: Bool)? {
        botMiddleware(text: text, roster: roster, liveGatewayId: live?.gatewayId, liveProfile: live?.profile,
                      onCanonicalChat: onCanonicalChat).map { ($0.text, $0.compacted) }
    }

    /// The draft tags someone (`plugin.tsx:806`).
    static func hasMentionToken(_ text: String) -> Bool { botHasMentionToken(text: text) }

    // MARK: - Avatar

    static func defaultShape(for name: String) -> String { botDefaultShape(name: name) }

    static func profileHue(_ name: String) -> Int? { botProfileHue(name: name).map(Int.init) }

    static func appearance(_ bot: RosterBot) -> BotAppearance { botAppearance(bot: bot) }

    static func hsl(_ h: Double, _ s: Double, _ l: Double) -> (Double, Double, Double) {
        let rgb = botHslToRgb(h: h, s: s, l: l)
        return (rgb.r, rgb.g, rgb.b)
    }

    /// Desktop's 160 × 160 raster of the vector face (`avatar-image.ts:138-157`).
    static func isBackfilledFacePng(_ dataURL: String) -> Bool { botIsBackfilledFacePng(dataUrl: dataURL) }

    // MARK: - SOUL

    static func composeSoul(name: String, title: String, description: String, customSoul: String, roster: [RosterBot], serverInjects: Bool) -> String {
        botComposeSoul(name: name, title: title, description: description, customSoul: customSoul, roster: roster, serverInjects: serverInjects)
    }

    /// A profile row carrying only a name and a Bot Mode title (for naming a bot not listed yet).
    static func titled(_ name: String, title: String) -> ProfileSummary { botTitledProfile(name: name, title: title) }

    /// Why a routine is not doing what is expected (`cron.tsx:411-416`).
    static func routineIssue(_ job: RoutineJob) -> String? { botRoutineIssue(job: job) }

    /// A routine is on (`cron.tsx:496-497`).
    static func routineActive(_ job: RoutineJob) -> Bool { botRoutineActive(job: job) }
}

/// Picked avatar images, as desktop normalises them (`avatar-image.ts:17-39`): the centred square,
/// 256 px, PNG; within the owner's 2 MB (`methods_profiles.py:441`). The drawing is platform glue,
/// not written for iOS yet.
enum BotAvatarImage {
    static var edge: Int { Int(botAvatarEdge()) }
    static var maxBytes: Int { Int(botAvatarMaxBytes()) }

    /// A prepared PNG as the `data:` URL `profiles.set_asset` takes; `png == nil` (it could not be
    /// drawn) is refused rather than sent as something it is not (review P3-7).
    static func pick(png: Data?) -> BotAvatarPick { botAvatarPick(png: png) }

    /// The bytes of a `data:` URL (for drawing it).
    static func bytes(_ dataURL: String) -> Data? { botAvatarBytes(dataUrl: dataURL) }
}
