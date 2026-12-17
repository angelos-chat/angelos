import Foundation
import HermesCore

/// One gateway's part of the phone's Bots tab (`botRosterGroups`).
struct BotRosterGroup: Identifiable, Equatable, Sendable {
    let gatewayId: String
    let title: String
    /// Its bots as the roster orders them (pinned first, then the latest activity), without the
    /// hidden ones and those the search leaves out.
    let bots: [RosterBot]
    /// Why a connected gateway whose roster was read shows no bots (the same Hermes added twice,
    /// or every bot hidden); `nil` when it shows some, while a search narrows the list, or before
    /// a read.
    let note: String?

    var id: String { gatewayId }
}

/// Hermes Bots on the phone: the Bots tab lists the listed gateways' bots, opens a bot's one chat on its
/// own stack, and holds the create / edit sheet and a bot's routines. The rules and the writes are
/// the Mac's (`HermesAppModel+Bots.swift`, `BotCapabilities.swift`); this is what the phone adds.
extension HermesAppModel {
    // MARK: - The Bots tab

    /// The Bots tab's rows: one group per listed gateway (the focused one, or every one with All
    /// Gateways, as the phone's other tabs), in the app's order, and the hidden bots of all of
    /// them, which fold away at the end. The search narrows both; it never re-ranks.
    func botRosterGroups() -> (groups: [BotRosterGroup], hidden: [RosterBot]) {
        let roster = botRoster
        let listed = Set(roster.map(\.gatewayId))
        let ordered = BotRules.ordered(BotRules.preferReachable(roster))
        let shown = BotRules.filter(ordered, query: bots.query, focusedGatewayId: activeGateway?.id)
        let searching = !bots.query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let groups = listedGateways.map { gateway -> BotRosterGroup in
            let rows = shown.filter { $0.gatewayId == gateway.id && !$0.isHidden }
            var note: String?
            if rows.isEmpty, !searching, isConnected(gateway.id), bots.rosters[gateway.id]?.value != nil {
                if !listed.contains(gateway.id), let twin = botRosterTwin(of: gateway.id, listed: listed) {
                    note = "The same Hermes as \(twin.name): its bots are listed there."
                } else if roster.contains(where: { $0.gatewayId == gateway.id }) {
                    note = "Every bot here is hidden."
                }
            }
            return BotRosterGroup(gatewayId: gateway.id, title: gateway.name, bots: rows, note: note)
        }
        return (groups, shown.filter { $0.isHidden && isListed($0.gatewayId) })
    }

    /// The gateway whose rows list `gatewayId`'s bots: the same backend added twice answers one
    /// `install_id`, and `botRoster` lists its bots once.
    private func botRosterTwin(of gatewayId: String, listed: Set<String>) -> GatewayConfig? {
        guard let install = bots.installIds[gatewayId] else { return nil }
        return gateways.first { $0.id != gatewayId && listed.contains($0.id) && bots.installIds[$0.id] == install }
    }

    /// The Bots list came on screen. The phone keeps no bot selected there: the selected bot is the
    /// one whose chat is on screen (its new activity re-reads that chat instead of marking the bot
    /// unread, `trackBotActivity`), and on the list no chat is.
    func botsListAppeared() {
        guard preferences.selectedBot != nil else { return }
        updatePreferences { $0.selectedBot = nil }
    }

    // MARK: - Chats Bot Row

    /// Visible, ordered bots for the horizontal row on Chats, scoped to `listedGateways`.
    func chatBotRowItems() -> [BotRowItem] {
        let listedIds = Set(listedGateways.map(\.id))
        return BotRowProjection.buildItems(
            roster: botRoster,
            listedGatewayIds: listedIds,
            activeGatewayId: activeGateway?.id,
            statusFor: { botRowStatus(for: $0) }
        )
    }

    /// Whether the horizontal bot row should be shown on Chats (absent when only the stock
    /// `default` bot is visible; shown if any non-default visible bot or custom default exists).
    var shouldShowChatsBotRow: Bool {
        let listedIds = Set(listedGateways.map(\.id))
        let visible = BotRowProjection.visibleBots(from: botRoster, listedGatewayIds: listedIds)
        return BotRowProjection.shouldShowRow(visibleBots: visible)
    }

    /// Computes live status indicators for `bot` without reordering.
    func botRowStatus(for bot: RosterBot) -> BotRowStatus {
        let canonicalRefs = canonicalSessionRefs(for: bot)
        let working = bots.opening.contains(bot.id)
            || bots.busy.contains(bot.id)
            || canonicalRefs.contains { ref in
                sessionMarks[ref]?.isRunning == true || sessions[ref]?.isRunning == true
            }
        let unread = bots.unread.contains(bot.id)
            || canonicalRefs.contains { ref in
                sessionMarks[ref]?.unread == true || sessions[ref]?.unread == true
            }
        let needsYou = canonicalRefs.contains { ref in
            let mark = sessionMarks[ref]
            if (mark?.pendingRequests ?? 0) > 0 || mark?.secureInput != nil { return true }
            return !(sessions[ref]?.unansweredRequests.isEmpty ?? true)
        }
        let open: Bool = {
            if let ref = selectedTab?.ref, botForChat(ref)?.id == bot.id { return true }
            return preferences.selectedBot == bot.id
        }()
        let error = canonicalRefs.contains { ref in
            guard case .notice(let notice)? = sessions[ref]?.entries.last else { return false }
            return notice.kind == .error
        }
        return BotRowStatus(open: open, working: working, unread: unread, needsYou: needsYou,
                            error: error, activityMs: bot.faceActivityMs)
    }

    private func canonicalSessionRefs(for bot: RosterBot) -> [SessionRef] {
        var refs = bot.canonicalIds.map { SessionRef(gatewayId: bot.gatewayId, sessionId: $0) }
        for (ref, botId) in bots.chats where botId == bot.id && !refs.contains(ref) {
            refs.append(ref)
        }
        return refs
    }

    // MARK: - Bot Chat

    /// Open `bot`'s one chat (`openBotChat`: found or made, never forked; a second tap joins the
    /// first) and give the tab that shows it, for the Bots tab to push. The tab is given at once
    /// (§3o.B): the bot's known chat from the device's copy, or its placeholder until the gateway
    /// names the chat, while the open goes on under it; a bot that can't be reached gives its chat
    /// with the reason and Retry (round 2). `nil` only when its gateway is gone.
    func openBotChatTab(_ bot: RosterBot) async -> ChatTab.ID? {
        guard bot.reachable, isConnected(bot.gatewayId) else {
            selectBot(bot)
            return showBotUnreachable(bot)
        }
        let expectedGeneration = botTasks.openGeneration + 1
        guard let started = startBotChatOpen(bot) else { return nil }
        let flight = started.flight
        if let preview = started.preview {
            Task { [weak self] in
                await flight.value
                if let self, self.botTasks.chatOpens[bot.id] == flight { self.botTasks.chatOpens[bot.id] = nil }
            }
            return preview
        }
        await flight.value
        if botTasks.chatOpens[bot.id] == flight { botTasks.chatOpens[bot.id] = nil }
        guard botTasks.openGeneration == expectedGeneration || preferences.selectedBot == bot.id else { return nil }
        guard bot.reachable, isConnected(bot.gatewayId) else { return nil }
        return botChatTabId(botId: bot.id)
    }

    /// The open tab of a bot's chat: the one an open selected, else any that shows it (by the chat
    /// this app opened for the bot, or the roster's canonical ids).
    func botChatTabId(botId: String) -> ChatTab.ID? {
        let known = bot(botId)
        let shows = { (tab: ChatTab) -> Bool in
            guard let ref = tab.ref else { return false }
            if self.bots.chats[ref] == botId { return true }
            guard let known, ref.gatewayId == known.gatewayId else { return false }
            return known.canonicalIds.contains(ref.sessionId)
        }
        if let tab = selectedTab, shows(tab) { return tab.id }
        return tabs.last(where: shows)?.id
    }

    // MARK: - The create / edit sheet

    /// The gateway a new bot goes to: the focused gateway when it is connected, else the first
    /// connected one.
    var newBotGatewayId: String? {
        if let focused = activeGateway?.id, isConnected(focused) { return focused }
        return gateways.first { isConnected($0.id) }?.id
    }

    /// "New Bot": the create sheet for `gatewayId` (else `newBotGatewayId`). It shows on the Bots
    /// tab, which the root view brings forward, so this is also the way in for the palette's
    /// "New bot…" (call it once the palette has closed). With no gateway connected it says so.
    func requestNewBot(gatewayId: String? = nil) {
        guard let target = gatewayId ?? newBotGatewayId, isConnected(target) else {
            let name = gatewayId.flatMap { gateway($0)?.name }
            lastError = name.map { "Connect \($0) first: the new bot is made on it." }
                ?? "Connect a gateway first: a new bot is made on one."
            return
        }
        requestBotEditor(.create(gatewayId: target))
    }

    func dismissBotEditor() {
        bots.editor = nil
    }

    /// Resolve regular sessions without assigning them a canonical bot chat.
    func chatOwner(gatewayId: String, profile: String?) -> RosterBot {
        let name = (profile?.isEmpty == false ? profile : nil) ?? Self.defaultProfile
        return botRoster.first { $0.gatewayId == gatewayId && $0.name == name }
            ?? RosterBot(gatewayId: gatewayId, gatewayName: gateway(gatewayId)?.name ?? "",
                         profile: BotRules.titled(name, title: ""))
    }

    /// What the sheet starts from: a new bot's empty form, or what the roster says of the bot (its
    /// description, model and look). Its SOUL and its tool picks come
    /// with `loadBotEditorForm`.
    func botEditorForm(_ request: BotEditorRequest) -> BotForm {
        switch request {
        case .create(let gatewayId):
            return BotForm(gatewayId: gatewayId)
        case .edit(let bot):
            var form = BotForm(gatewayId: bot.gatewayId)
            form.name = botDisplayName(bot)
            form.description = bot.profile.description ?? bot.meta?.description ?? ""
            form.model = bot.profile.model ?? ""
            form.provider = bot.profile.provider ?? ""
            form.color = bot.meta?.color.flatMap { botPresetColor(value: $0) }
            form.shape = bot.meta?.shape.flatMap { botShapePick(shape: $0) }
            return form
        }
    }

    /// The rest of the sheet, from the gateway: a bot's SOUL, role, model and tool picks
    /// (`profiles.describe`), or for a new bot the picks of the gateway's `default` profile, which
    /// it starts from (desktop's create dialog without a clone). A new bot's form always loads;
    /// its picks are `nil` when the gateway did not list them.
    func loadBotEditorForm(_ request: BotEditorRequest, form: BotForm) async -> LoadState<BotForm> {
        var form = form
        switch request {
        case .create:
            form.capabilities = await loadBotCapabilityPicks(gatewayId: form.gatewayId, profile: Self.defaultProfile)
        case .edit(let bot):
            do {
                let details = try await client.describeProfile(gatewayId: bot.gatewayId, name: bot.name)
                form.description = details.description
                form.soul = details.soul
                if !details.model.isEmpty { form.model = details.model }
                if !details.modelProvider.isEmpty { form.provider = details.modelProvider }
                form.capabilities = BotCapabilityPicks(details)
            } catch {
                return .failed("Could not read \(botDisplayName(bot))’s settings: \(error.hermesMessage)")
            }
        }
        return .loaded(form)
    }

    /// Save the sheet: make the bot (its chat opens and gets its intro, `createBot`) or save the
    /// edit (`saveBot`). Done closes the sheet; a guarded model or a failure leaves it open.
    func saveBotEditor(_ request: BotEditorRequest, form: BotForm, original: BotForm, confirmModel: Bool = false) async -> BotSaveResult {
        let result: BotSaveResult
        switch request {
        case .create:
            result = await createBot(form)
        case .edit(let bot):
            result = await saveBot(bot, form: form, original: original, confirmModel: confirmModel)
        }
        if result == .done, bots.editor?.id == request.id { bots.editor = nil }
        return result
    }

    /// The models a bot can pick on its gateway, as its own profile sees them (a new bot: the
    /// gateway's `default`). A failure is returned, not put in `lastError`: the sheet shows it,
    /// since the app's alert cannot show over a sheet.
    func botModelOptions(gatewayId: String, profile: String) async -> LoadState<ModelOptions> {
        do {
            return .loaded(try await client.modelOptions(gatewayId: gatewayId, sessionId: nil, profile: profile))
        } catch {
            return .failed(error.hermesMessage)
        }
    }

    // MARK: - Routines

    /// The question before removing one of a bot's routines, asked inside the Routines sheet (the
    /// app's alert cannot show over a sheet); `confirm` then removes it, as after
    /// `requestDeleteRoutine`.
    func routineDeletion(_ bot: RosterBot, job: RoutineJob) -> PendingConfirmation {
        PendingConfirmation(kind: .deleteRoutine(bot.scope, jobId: job.jobId, title: routineTitle(job: job)))
    }
}

extension BotForm {
    /// The profile id the typed name becomes (`botProfileSlug`).
    var slug: String { botProfileSlug(name: name) }

    /// The roster id a new bot gets.
    var botId: String { "\(gatewayId)::\(slug)" }

    /// Preserve the typed spelling during entry, including mixed-case and non-ASCII names.
    var shownName: String {
        let typed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if !typed.isEmpty { return typed }
        guard !slug.isEmpty else { return "" }
        return BotRules.displayName(RosterBot(gatewayId: gatewayId, gatewayName: "", profile: BotRules.titled(slug, title: "")), remote: false)
    }

    /// The bot as the sheet's preview draws it: `base` (or a new profile under the typed name) with
    /// the colour picked so far. A look changed from `original` counts as the user's own,
    /// so it shows on the primary bot too (`botAppearance`).
    func previewBot(_ base: RosterBot?, original: BotForm) -> RosterBot {
        let name = base?.name ?? slug
        var profile = base?.profile ?? BotRules.titled(name, title: "")
        var meta = profile.botMeta ?? BotMeta()
        meta.color = color
        meta.shape = shape
        if color != original.color || shape != original.shape { meta.custom = true }
        profile.botMeta = meta
        return RosterBot(gatewayId: gatewayId, gatewayName: base?.gatewayName ?? "", profile: profile)
    }
}

extension BotRules {
    /// The sheet's colour swatches (`#rrggbb`, the profile palette's hues).
    static var swatches: [String] { botColorSwatches() }

    /// When a routine runs next, worded like the cron jobs ("in 3h", "now", "overdue"); `nil` for
    /// one that is off or has no next run.
    static func routineNext(_ job: RoutineJob, now: Date = Date()) -> String? {
        guard routineActive(job), let next = CronSchedule.date(job.nextRunAt) else { return nil }
        let seconds = next.timeIntervalSince(now)
        if seconds < -CronSchedule.overdueGrace { return "overdue" }
        if seconds < 60 { return "now" }
        if seconds < 3600 { return "in \(Int(seconds / 60))m" }
        if seconds < 86_400 { return "in \(Int(seconds / 3600))h" }
        return "in \(Int(seconds / 86_400))d"
    }
}
