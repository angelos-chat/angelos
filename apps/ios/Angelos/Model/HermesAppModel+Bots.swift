import Foundation
import HermesCore

/// Hermes Bots' state in the model (desktop `plugins/hermes-bots`, upstream `bba2061988e`).
struct BotsState {
    /// Each gateway's last good `profiles.list` (a failed refresh keeps it, `cron.tsx:205` / the
    /// roster's retained rows, `data.ts:1184-1227`).
    var rosters: [String: LoadState<[ProfileSummary]>] = [:]
    /// The gateway injects the teammate protocol itself (`bot_mode_protocol`).
    var protocolInjected: [String: Bool] = [:]
    /// Bot id → its avatar image (`data:` URL) from `profiles.get_asset`.
    var avatars: [String: String] = [:]
    /// Bots with activity the user has not seen (`roster-actions.ts:55-123`).
    var unread: Set<String> = []
    /// Bots whose chat is being found or made.
    var opening: Set<String> = []
    /// Bots with a write in flight (hide, pin, duplicate, delete).
    var busy: Set<String> = []
    /// Bot id → its routines as the pane shows them, and how many the store holds in all.
    var routines: [String: LoadState<[RoutineJob]>] = [:]
    var routineTotals: [String: Int] = [:]
    var routinesBusy: Set<String> = []
    /// Bot id → failure from the last routine action (pause/resume/delete), isolated from
    /// `model.lastError` so Routines never consumes or races the global root alert channel.
    var routineErrors: [String: String] = [:]
    var editor: BotEditorRequest?
    /// Reveal hidden bots (dimmed), for this run only (`hidden-bots.ts:22-23`).
    var showHidden = false
    var query = ""
    /// The Bot Chats this app opened: session → bot id.
    var chats: [SessionRef: String] = [:]
    /// A bot's known chat on screen from the device's copy while `openBotChat` confirms it is
    /// still the bot's chat (§3o.B): session → bot id. Its history is read once that answers.
    var confirming: [SessionRef: String] = [:]
    /// A bot's chat whose open failed under its copy (§3o.B): Retry opens the bot again.
    var openFailed: [SessionRef: BotOpenFailure] = [:]
    /// Gateway id → its backend's `install_id`.
    var installIds: [String: String] = [:]
}

/// Bookkeeping the views never read.
final class BotTasks {
    var rosterRefresh: [String: Task<Void, Never>] = [:]
    /// The throttled `sessions.changed` reads, apart from the writes' refreshes (review P3-1).
    var changeRefresh: [String: Task<Void, Never>] = [:]
    var chatOpens: [String: Task<Void, Never>] = [:]
    /// Bot id → the newest activity seen (`rosterWatermarks`), seeded per gateway on its first read.
    var watermarks: [String: Double] = [:]
    var seeded: Set<String> = []
    var avatarsAsked: Set<String> = []
    /// Bots panes on screen (one per window) and the one poller they share (review P3-3).
    var panesShown = 0
    var poller: Task<Void, Never>?
    /// The app is frontmost; the poll waits while it is not.
    var appActive = true
    /// When a send last read a cold roster (review P3-4).
    var lastColdRead: Date?
    /// Gateway id → when its roster was last read (Batch 5 residual 2).
    var lastRosterRead: [String: Date] = [:]
    /// The least time between two roster reads a `sessions.changed` asks for: desktop's poll.
    var changeReadInterval: TimeInterval = LiveSync.botRosterInterval
    /// Bots whose new chat should get the intro turn, set by `createBot` before its first await,
    /// so an open a click starts meanwhile still sends it (Batch 5 residual 3).
    var introWanted: Set<String> = []
    /// Bumped by every user open of a bot chat (`getBotOpenGeneration`, `plugin.tsx:687-693`).
    var openGeneration = 0
}

/// A bot's open that failed while its known chat was on screen from the device's copy (§3o.B).
struct BotOpenFailure: Equatable, Sendable {
    let botId: String
    let message: String
}

/// The bot's known chat shown at the tap, from the device's copy (§3o.B): its tab and session.
struct BotChatPreview: Equatable, Sendable {
    let tabId: UUID
    let ref: SessionRef
    /// The tap opened this tab; one already open is left as it was.
    var created = false
}

extension HermesAppModel.ChatTab {
    /// A bot's chat before the gateway names it (`openBotPlaceholderTab`, §3o.B round 2).
    var isBotPlaceholder: Bool { sessionId?.isEmpty == true }
}

/// A gateway that failed to give its roster.
struct BotRosterFailure: Identifiable, Equatable, Sendable {
    let gatewayId: String
    let message: String
    var id: String { gatewayId }
}

/// The create / edit sheet.
enum BotEditorRequest: Identifiable, Equatable {
    case create(gatewayId: String)
    case edit(RosterBot)

    var id: String {
        switch self {
        case .create(let gatewayId): "create:\(gatewayId)"
        case .edit(let bot): "edit:\(bot.id)"
        }
    }
}

/// What the create / edit sheet fills in.
struct BotForm: Equatable, Sendable {
    var gatewayId: String
    var name = ""
    var description = ""
    /// The user's own SOUL (create: replaces the generated persona; edit: the profile's SOUL.md).
    var soul = ""
    var model = ""
    var provider = ""
    /// `#rrggbb`; `nil` keeps the name's hue.
    var color: String? = nil
    var shape: String? = nil
    /// The Advanced picks (toolsets, skills, MCP servers); `nil` until loaded.
    var capabilities: BotCapabilityPicks? = nil
}

/// How a sheet's save went.
enum BotSaveResult: Equatable, Sendable {
    case done
    /// A guarded model pick: ask, then save again with `confirmExpensiveModel`.
    case confirmModel(String)
    case failed(String)
}

extension HermesAppModel {
    /// The Bot Chat's tab title (`canonical-chat.ts:50,192`).
    static let botChatTitle = "Bot Chat"

    // MARK: - Roster

    /// The union of every gateway's roster, the focused gateway first; a gateway not connected now
    /// keeps its last rows, unreachable (`data.ts:1184-1227`).
    var botRoster: [RosterBot] {
        // Connected gateways first, then the focused one (a stable order otherwise).
        let ordered = gateways.enumerated().sorted { a, b in
            let rank = { (g: GatewayConfig) in (self.isConnected(g.id) ? 0 : 2) + (g.isActive ? 0 : 1) }
            return (rank(a.element), a.offset) < (rank(b.element), b.offset)
        }.map(\.element)
        // The same backend added twice answers the same `install_id` (`methods_profiles.py:293-296`):
        // its bots are listed once, under the first of its gateways (review P3-5), a connected one
        // when there is one, so a disconnected twin cannot hide reachable bots (Batch 5 residual 4).
        var seenInstalls: Set<String> = []
        let rosters = ordered.compactMap { gateway -> (gatewayId: String, gatewayName: String, profiles: [ProfileSummary], reachable: Bool)? in
            guard let profiles = bots.rosters[gateway.id]?.value else { return nil }
            if let install = bots.installIds[gateway.id], !seenInstalls.insert(install).inserted { return nil }
            return (gateway.id, gateway.name, profiles, isConnected(gateway.id))
        }
        return BotRules.union(rosters)
    }

    func bot(_ id: String?) -> RosterBot? {
        guard let id else { return nil }
        return botRoster.first { $0.id == id }
    }

    var selectedBot: RosterBot? { bot(preferences.selectedBot) }

    var sidebarMode: SidebarMode { preferences.sidebarMode }

    /// Is a gateway's roster still loading for the first time / failed with nothing to show?
    var botRosterLoading: Bool {
        gateways.contains { isConnected($0.id) && bots.rosters[$0.id]?.isLoading == true }
    }

    var botRosterErrors: [BotRosterFailure] {
        gateways.compactMap { g in bots.rosters[g.id]?.error.map { BotRosterFailure(gatewayId: g.id, message: $0) } }
    }

    /// The Bots pane's sections: hidden bots left out (unless revealed), unreachable twins
    /// dropped, the search applied, pinned first then by activity.
    func botSections() -> (visible: [BotRosterSection], hidden: [RosterBot]) {
        var all = BotRules.ordered(BotRules.preferReachable(botRoster))
        if !sidebarShowsAllGateways, gateways.count > 1, let activeId = activeGateway?.id {
            all = all.filter { $0.gatewayId == activeId }
        }
        let filtered = BotRules.filter(all, query: bots.query, focusedGatewayId: activeGateway?.id)
        let visible = filtered.filter { !$0.isHidden }
        let hidden = filtered.filter(\.isHidden)
        return (BotRules.sections(visible, gateways: gateways.map { ($0.id, $0.name) }), hidden)
    }

    /// The name a bot shows (another gateway's untitled default reads as that gateway).
    func botDisplayName(_ bot: RosterBot) -> String {
        BotRules.displayName(bot, remote: bot.gatewayId != activeGateway?.id)
    }

    /// Switch the left column's active tab (Chats, Projects, Telegram, or Bots), remembered as a
    /// layout choice. Leaving Bots takes the Routines pane off the rail.
    func setSidebarMode(_ mode: SidebarMode) {
        guard preferences.sidebarMode != mode else { return }
        updatePreferences { p in
            p.sidebarMode = mode
            if mode != .bots, p.railPane == .routines { p.railPane = .details }
        }
        switch mode {
        case .bots:
            Task { await refreshBotRosters() }
        case .projects:
            for gateway in gateways where isConnected(gateway.id) {
                Task { await refreshProjects(gatewayId: gateway.id) }
            }
        case .sessions, .telegram:
            break
        }
    }

    func refreshBotRosters() async {
        for gateway in gateways where isConnected(gateway.id) {
            await refreshBotRoster(gatewayId: gateway.id)
        }
    }

    /// Read one gateway's bots (`profiles.list` with session fields). A failed read keeps the last
    /// good rows.
    func refreshBotRoster(gatewayId: String) async {
        guard !isShutDown, isConnected(gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        if bots.rosters[gatewayId]?.value == nil { bots.rosters[gatewayId] = .loading }
        botTasks.lastRosterRead[gatewayId] = Date()
        do {
            let roster = try await client.botRoster(gatewayId: gatewayId)
            guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
            bots.rosters[gatewayId] = .loaded(roster.profiles)
            if gatewayId == activeGateway?.id {
                syncShareDestinationSnapshot()
            }
            bots.protocolInjected[gatewayId] = roster.botModeProtocol
            bots.installIds[gatewayId] = roster.installId
            trackBotActivity(gatewayId: gatewayId)
            pullBotAvatars(gatewayId: gatewayId)
        } catch {
            guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
            if bots.rosters[gatewayId]?.value == nil { bots.rosters[gatewayId] = .failed(error.hermesMessage) }
        }
    }

    /// A Bots pane came on screen / went away. One poller serves every pane (one per window): every
    /// 5 s it re-reads the rosters (desktop `useRoster`, `refetchInterval: 5000`, `data.ts:955-966`),
    /// and only while the app is active (react-query does not refetch a hidden page by default,
    /// `refetchIntervalInBackground: false`).
    func botsPaneShown(_ shown: Bool) {
        if shown, isShutDown { return }
        botTasks.panesShown = max(0, botTasks.panesShown + (shown ? 1 : -1))
        if botTasks.panesShown == 0 {
            botTasks.poller?.cancel()
            botTasks.poller = nil
        } else if botTasks.poller == nil {
            let lifecycle = lifecycleGeneration
            botTasks.poller = Task { [weak self] in
                while !Task.isCancelled {
                    guard let self, self.isLifecycleActive(lifecycle) else { return }
                    await self.botPollTick()
                    try? await Task.sleep(for: .seconds(LiveSync.botRosterInterval))
                }
            }
        }
    }

    var isPollingBotRosters: Bool { botTasks.poller != nil }

    /// The app became active or inactive; becoming active reads the rosters at once. Every call
    /// with `true` counts as a return to the front (`appActivations`), also when the model already
    /// took the app as active: the app passes in only changes, and the first may be this one.
    func setAppActive(_ active: Bool) {
        let changed = active != botTasks.appActive
        let woke = active && !botTasks.appActive
        botTasks.appActive = active
        if active { appActivations &+= 1 }
        handleAppActiveChanged(active)
        if changed {
            capabilityActivityChanged()
            adminAppActiveChanged(active)
            onPreviewAppActiveChanged(active)
            onKanbanAppActiveChanged(active)
        }
        if woke, botTasks.panesShown > 0 { Task { await botPollTick() } }
    }

    /// One poll: nothing while the app is inactive or no Bots pane is shown.
    func botPollTick() async {
        guard !isShutDown, botTasks.appActive, botTasks.panesShown > 0 else { return }
        await refreshBotRosters()
        guard !isShutDown else { return }
        await groupListPollTick()
    }

    /// `sessions.changed` in Bots mode. It comes about every 2 s while any turn streams
    /// (`change_watcher.py:469,486`), on top of the 5 s poll: at most one roster read per
    /// `changeReadInterval` per gateway, a burst waiting for the next slot (Batch 5 residual 2).
    /// Review P3-1: none while the 5 s poller runs (it reads anyway, `data.ts:955-966`) or while the
    /// app is inactive (the poll waits then on purpose); in its own task slot, so it never pushes
    /// back a write's 0.4 s refresh.
    func botRosterChanged(_ gatewayId: String) {
        guard !isShutDown, botTasks.poller == nil, botTasks.appActive else { return }
        let lifecycle = lifecycleGeneration
        let since = botTasks.lastRosterRead[gatewayId].map { Date().timeIntervalSince($0) } ?? .infinity
        let delay = max(LiveSync.changeDebounceSeconds, botTasks.changeReadInterval - since)
        botTasks.changeRefresh[gatewayId]?.cancel()
        botTasks.changeRefresh[gatewayId] = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(Int(delay * 1000)))
            guard !Task.isCancelled, let self, self.isLifecycleActive(lifecycle),
                  self.botTasks.poller == nil, self.botTasks.appActive else { return }
            await self.refreshBotRoster(gatewayId: gatewayId)
        }
    }

    /// Bursts of changes: one roster read after a short pause.
    func scheduleBotRosterRefresh(_ gatewayId: String, after delay: TimeInterval = LiveSync.changeDebounceSeconds) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        botTasks.rosterRefresh[gatewayId]?.cancel()
        botTasks.rosterRefresh[gatewayId] = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(Int(delay * 1000)))
            guard !Task.isCancelled, let self, self.isLifecycleActive(lifecycle) else { return }
            await self.refreshBotRoster(gatewayId: gatewayId)
        }
    }

    /// `trackInboundActivity` (`roster-actions.ts:55-123`): a bot whose activity moved past its
    /// watermark while its chat is not the selected one is unread. The first read of a gateway only
    /// seeds, so old history is never unread. The selected bot's chat on screen is re-read instead.
    private func trackBotActivity(gatewayId: String) {
        let seeding = !botTasks.seeded.contains(gatewayId)
        botTasks.seeded.insert(gatewayId)
        for bot in botRoster where bot.gatewayId == gatewayId {
            let ts = bot.activitySession?.lastActive ?? 0
            let previous = botTasks.watermarks[bot.id] ?? 0
            botTasks.watermarks[bot.id] = max(previous, ts)
            guard !seeding, ts > previous else { continue }
            if preferences.selectedBot == bot.id {
                refreshOnScreenBotChat(bot)
                continue
            }
            bots.unread.insert(bot.id)
        }
    }

    /// The open Bot Chat moved on the gateway (a cron delivery, a teammate, another machine): none
    /// of that reaches this window's stream, so re-read it (`roster-actions.ts:125-140`), unless a
    /// turn runs here.
    private func refreshOnScreenBotChat(_ bot: RosterBot) {
        for tab in [selectedTab, splitTab].compactMap({ $0 }) {
            guard let ref = tab.ref, ref.gatewayId == bot.gatewayId,
                  bot.canonicalIds.contains(ref.sessionId) || bots.chats[ref] == bot.id,
                  let state = sessions[ref], state.historyLoaded, !state.isRunning, state.pendingRequestCount == 0
            else { continue }
            Task { await resync(ref) }
        }
    }

    /// Avatar images of the rows that have one (`profile-ops.ts:167-217`). Desktop's own 160 px
    /// raster of the vector face is not a photo: the face is drawn instead.
    private func pullBotAvatars(gatewayId: String) {
        guard !isShutDown, gateway(gatewayId) != nil else { return }
        let lifecycle = lifecycleGeneration
        for bot in botRoster where bot.gatewayId == gatewayId && bot.profile.hasAvatar && !botTasks.avatarsAsked.contains(bot.id) {
            botTasks.avatarsAsked.insert(bot.id)
            Task { [weak self] in
                guard let self, self.isLifecycleActive(lifecycle), self.gateway(gatewayId) != nil else { return }
                guard let asset = try? await self.client.getProfileAvatar(gatewayId: gatewayId, name: bot.name),
                      self.isLifecycleActive(lifecycle), self.gateway(gatewayId) != nil,
                      asset.found, let data = asset.data else { return }
                if BotRules.isBackfilledFacePng(data) && bot.meta?.imageKind != "photo" { return }
                self.bots.avatars[bot.id] = data
            }
        }
    }

    func forgetBots(gatewayId: String) {
        botTasks.rosterRefresh.removeValue(forKey: gatewayId)?.cancel()
        botTasks.changeRefresh.removeValue(forKey: gatewayId)?.cancel()
        bots.rosters[gatewayId] = nil
        bots.protocolInjected[gatewayId] = nil
        bots.installIds[gatewayId] = nil
        let prefix = "\(gatewayId)::"
        for key in Array(botTasks.chatOpens.keys) where key.hasPrefix(prefix) {
            botTasks.chatOpens.removeValue(forKey: key)?.cancel()
        }
        bots.avatars = bots.avatars.filter { !$0.key.hasPrefix(prefix) }
        bots.unread = bots.unread.filter { !$0.hasPrefix(prefix) }
        bots.routines = bots.routines.filter { !$0.key.hasPrefix(prefix) }
        bots.routineErrors = bots.routineErrors.filter { !$0.key.hasPrefix(prefix) }
        bots.chats = bots.chats.filter { $0.key.gatewayId != gatewayId }
        bots.confirming = bots.confirming.filter { $0.key.gatewayId != gatewayId }
        bots.openFailed = bots.openFailed.filter { $0.key.gatewayId != gatewayId }
        botTasks.seeded.remove(gatewayId)
        botTasks.avatarsAsked = botTasks.avatarsAsked.filter { !$0.hasPrefix(prefix) }
    }

    func shutdownBots() {
        botTasks.panesShown = 0
        botTasks.poller?.cancel()
        botTasks.poller = nil
        botTasks.rosterRefresh.values.forEach { $0.cancel() }
        botTasks.rosterRefresh.removeAll()
        botTasks.changeRefresh.values.forEach { $0.cancel() }
        botTasks.changeRefresh.removeAll()
        botTasks.chatOpens.values.forEach { $0.cancel() }
        botTasks.chatOpens.removeAll()
        botTasks.openGeneration &+= 1
    }

    // MARK: - Selection and the Bot Chat

    /// Select a bot: the roster highlight and the Routines scope (`saveSelectedRosterBot`).
    func selectBot(_ bot: RosterBot) {
        bots.unread.remove(bot.id)
        updatePreferences { $0.selectedBot = bot.id }
    }

    /// The bot whose forever chat `ref` is (`chat-empty.tsx:24-55` `botForStoredId`).
    func botForChat(_ ref: SessionRef) -> RosterBot? {
        if let id = bots.chats[ref], let bot = bot(id) { return bot }
        return botRoster.first { $0.gatewayId == ref.gatewayId && $0.canonicalIds.contains(ref.sessionId) }
    }

    /// This tab is some bot's canonical chat (`isCanonicalChatOnScreen`, matched on the durable row
    /// or the lineage tip, `canonical-chat.ts:97-108`). Desktop asks it of the selected bot only,
    /// having one chat on screen; with split panes any Bot Chat counts (review P2-3).
    func isBotChat(_ tab: ChatTab) -> Bool {
        guard let ref = tab.ref else { return false }
        return botForChat(ref) != nil
    }

    /// Open the bot's one forever chat, finding it by title or making it (`openBotCanonicalChat` /
    /// `createCanonicalChat`, core `open_bot_chat`). The only way in, so one open runs per bot: a
    /// second one while it is on its way joins it and sends nothing (`canonicalCreations`,
    /// `canonical-chat.ts:38-40,483-515,661-667`). `kickoff` (a new bot only) asks for the intro.
    func openBotChat(_ bot: RosterBot, kickoff: Bool = false) async {
        guard let flight = startBotChatOpen(bot, kickoff: kickoff)?.flight else { return }
        await flight.value
        if botTasks.chatOpens[bot.id] == flight { botTasks.chatOpens[bot.id] = nil }
    }

    /// Starts the bot's open, or joins the one on its way, and gives its flight with the tab on
    /// screen while the open runs (§3o.B): the bot's known chat from the device's copy, or its
    /// placeholder. `nil` when the bot cannot be reached: its chat shows why, with Retry.
    func startBotChatOpen(_ bot: RosterBot, kickoff: Bool = false) -> (flight: Task<Void, Never>, preview: ChatTab.ID?)? {
        selectBot(bot)
        guard bot.reachable, isConnected(bot.gatewayId) else {
            showBotUnreachable(bot)
            return nil
        }
        botTasks.openGeneration += 1
        if let flight = botTasks.chatOpens[bot.id] {
            // A second tap while the bot's chat is still being confirmed shows it again.
            let ref = bots.confirming.first { $0.value == bot.id }?.key
            let shown = ref.flatMap { ref in tabs.first { $0.ref == ref } }
            if let shown, shown.id != selectedTabId { select(shown.id) }
            return (flight: flight, preview: shown?.id)
        }
        let preview = showBotPreview(bot)
        let flight = Task { await performOpenBotChat(bot, kickoff: kickoff, preview: preview) }
        botTasks.chatOpens[bot.id] = flight
        return (flight: flight, preview: preview?.tabId)
    }

    /// A tapped bot's chat is on screen at once (§3o.B): as it is open, or from the device's copy,
    /// or the skeleton when there is none. It stays read-only under "Loading new messages…" until
    /// `openBotChat` confirms it is still the bot's chat and its history is read. A bot with no
    /// known chat yet, or whose chat is open under another profile (the profile guard: those rows
    /// are not shown as the bot's), shows its placeholder under the skeleton until the gateway
    /// names the chat (round 2). Another bot's placeholder goes: this tap supersedes it.
    private func showBotPreview(_ bot: RosterBot) -> BotChatPreview? {
        guard gateway(bot.gatewayId) != nil else { return nil }
        for tab in tabs where tab.isBotPlaceholder && (tab.gatewayId != bot.gatewayId || tab.profile != bot.name) {
            closeTab(tab.id)
        }
        let canonical = bot.profile.canonicalSession
        if let id = (canonical?.resolvedId?.nilIfEmpty ?? canonical?.id)?.nilIfEmpty {
            let ref = SessionRef(gatewayId: bot.gatewayId, sessionId: id)
            if sessions[ref].map({ $0.profile == bot.name }) ?? true,
               !tabs.contains(where: { $0.ref == ref && $0.profile != bot.name }) {
                let created = !tabs.contains { $0.ref == ref }
                bots.confirming[ref] = bot.id
                bots.openFailed[ref] = nil
                openSession(gatewayId: bot.gatewayId, sessionId: id, profile: bot.name, title: Self.botChatTitle, readHistory: false)
                if let tab = tabs.first(where: { $0.ref == ref }) {
                    closeBotPlaceholder(of: bot, handingTo: tab.id)
                    return BotChatPreview(tabId: tab.id, ref: ref, created: created)
                }
                bots.confirming[ref] = nil
            }
        }
        let tabId = openBotPlaceholderTab(gatewayId: bot.gatewayId, profile: bot.name)
        let ref = SessionRef(gatewayId: bot.gatewayId, sessionId: "")
        bots.confirming[ref] = bot.id
        bots.openFailed[ref] = nil
        return BotChatPreview(tabId: tabId, ref: ref, created: true)
    }

    private func closeBotPlaceholder(of bot: RosterBot, handingTo other: ChatTab.ID) {
        for tab in tabs where tab.isBotPlaceholder && tab.gatewayId == bot.gatewayId && tab.profile == bot.name {
            // What was typed and picked there (a Retry) goes with the bot's chat (§3o.C).
            let words = draft(for: tab.id)
            if !words.isEmpty, draft(for: other).isEmpty { setDraft(words, for: other) }
            carryHeldPicks(from: tab.id, to: other)
            closeTab(tab.id)
        }
    }

    /// A tapped bot whose computer can't be reached (§3o.B round 2): its chat is on screen all the
    /// same (from the copy, else the placeholder) with the reason and Retry, as a failed read is.
    @discardableResult
    func showBotUnreachable(_ bot: RosterBot) -> ChatTab.ID? {
        let message = "Hermes couldn’t reach the computer \(botDisplayName(bot)) runs on. Reconnect \(bot.gatewayName), then try again."
        // Another open of this bot still on its way keeps its own chat.
        guard botTasks.chatOpens[bot.id] == nil, let preview = showBotPreview(bot) else {
            lastError = message
            return nil
        }
        bots.confirming[preview.ref] = nil
        bots.openFailed[preview.ref] = BotOpenFailure(botId: bot.id, message: message)
        return preview.tabId
    }

    private func performOpenBotChat(_ bot: RosterBot, kickoff: Bool, preview: BotChatPreview?) async {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        bots.opening.insert(bot.id)
        // The copy's read goes on after this open, and lifts the indicator itself.
        var reading = false
        defer {
            bots.opening.remove(bot.id)
            // Moved or failed: the copy no longer waits on this open.
            if !reading, let preview, bots.confirming[preview.ref] == bot.id { bots.confirming[preview.ref] = nil }
        }
        // The copy is still on screen in its tab.
        let shown = { preview.flatMap { self.tab($0.tabId)?.ref == $0.ref ? $0 : nil } }
        do {
            let answer = try await client.openBotChat(gatewayId: bot.gatewayId, profile: bot.name,
                                                      canonicalSessionId: bot.profile.canonicalSession?.id, create: true)
            guard !Task.isCancelled, isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return }
            guard let open = answer else {
                if let copy = shown() {
                    bots.openFailed[copy.ref] = BotOpenFailure(botId: bot.id, message: "Could not open \(botDisplayName(bot))’s chat.")
                }
                return
            }
            let ref = SessionRef(gatewayId: bot.gatewayId, sessionId: open.sessionId)
            let copy = shown()
            // The tab shown at the tap was closed meanwhile (superseded): the chat opens without
            // taking the screen.
            let foreground = preview == nil || copy != nil
            // The profile guard: a chat held here under another profile is not shown as the
            // bot's; the tab on screen says why, with Retry.
            if let copy, copy.ref != ref,
               tabs.contains(where: { $0.ref == ref && $0.profile != bot.name })
                || sessions[ref].map({ $0.profile != bot.name }) == true {
                bots.openFailed[copy.ref] = BotOpenFailure(
                    botId: bot.id, message: "\(botDisplayName(bot))’s chat is already open under a different profile."
                )
                return
            }
            bots.chats[ref] = bot.id
            // The copy was another chat (an older tip, or one that is gone), or the placeholder:
            // its tab shows the bot's chat instead, in place, as a reclaimed one does, and reads
            // it. When that chat is open in another tab already, that tab shows it instead.
            var moved = false
            if let copy, copy.ref != ref {
                bots.confirming[copy.ref] = nil
                if let other = tabs.first(where: { $0.ref == ref && $0.id != copy.tabId }) {
                    releaseBotPreview(copy, to: other.id)
                } else if let snapshot = open.snapshot,
                          adoptBotPlaceholder(copy.tabId, snapshot: snapshot, profile: bot.name, title: Self.botChatTitle) {
                    // A chat made now takes the placeholder's tab as it came.
                    moved = true
                } else {
                    retargetTabs(copy.ref, to: open.sessionId, title: Self.botChatTitle)
                    moved = true
                }
            }
            if let snapshot = open.snapshot, copy?.ref != ref {
                let tabId: ChatTab.ID
                if moved, let copy {
                    // The copy's tab follows the chat made now; it is read there.
                    select(copy.tabId)
                    tabId = copy.tabId
                } else {
                    tabId = adoptAttachedSession(snapshot, gatewayId: bot.gatewayId, profile: bot.name, title: Self.botChatTitle,
                                                 foreground: foreground)
                }
                // What was picked under the placeholder or the copy goes now, before the intro
                // (§3o.C); a chat that is re-read first gets it when its history lands (`resume`).
                if !(moved && (snapshot.messageCount ?? 0) > 0) { await applyHeldPicks(in: tabId) }
                // The intro turn: a new bot's (`kickoff`), or the compat write that keeps an older
                // gateway from pruning an untitled lazy session (`canonical-chat.ts:610-657`).
                // Mounted first, then sent after desktop's 400 ms. A bot `createBot` is still
                // making wants its intro even when a click started this open (Batch 5 residual 3;
                // desktop has the race, `canonical-chat.ts:503-506`); the flag is read at the send.
                let wanted = { kickoff || !open.titled || self.botTasks.introWanted.contains(bot.id) }
                if open.created && wanted() {
                    try? await Task.sleep(for: .milliseconds(400))
                    guard !Task.isCancelled, isLifecycleActive(lifecycle) else { return }
                    // Wanted only through `createBot`'s flag (a click raced it): `createBot` may not
                    // have checked for a ready provider yet, so check here (`create-dialog.tsx:657-665`;
                    // review P3-2).
                    var send = wanted()
                    if send, !kickoff, open.titled {
                        let problem = await client.botRuntimeProblem(gatewayId: bot.gatewayId, profile: bot.name)
                        guard !Task.isCancelled, isLifecycleActive(lifecycle) else { return }
                        send = problem == nil && wanted()
                    }
                    if send {
                        botTasks.introWanted.remove(bot.id)
                        await submit(BotRules.kickoffText, in: tabId, asCommand: false, includeStaged: false)
                    }
                }
            } else if let tabId = moved ? copy?.tabId : tabs.first(where: { $0.ref == ref })?.id {
                // Already open: show it and re-read it (`forceResume`, `canonical-chat.ts:157-162`).
                if foreground { select(tabId) }
                if copy?.ref == ref {
                    // The copy is the bot's chat: read as a first open is, under the same
                    // indicator, which goes once the live history is in.
                    reading = true
                    let generation = botTasks.openGeneration
                    Task { [weak self] in
                        await self?.resync(ref)
                        guard let self, self.botTasks.openGeneration == generation, self.bots.confirming[ref] == bot.id else { return }
                        self.bots.confirming[ref] = nil
                        // Confirmed and read: what was picked meanwhile goes now (§3o.C).
                        await self.applyHeldPicks(ref)
                    }
                } else if !moved {
                    await resync(ref)
                }
            } else {
                openSession(gatewayId: bot.gatewayId, sessionId: open.sessionId, profile: bot.name, title: Self.botChatTitle,
                            foreground: foreground)
            }
            guard !Task.isCancelled, isLifecycleActive(lifecycle) else { return }
            scheduleBotRosterRefresh(bot.gatewayId)
        } catch {
            guard !Task.isCancelled, isLifecycleActive(lifecycle) else { return }
            if let copy = shown(), bots.confirming[copy.ref] == bot.id {
                // The copy stays on screen with what went wrong; Retry opens the bot again.
                bots.openFailed[copy.ref] = BotOpenFailure(
                    botId: bot.id, message: "Could not open \(botDisplayName(bot))’s chat. (\(error.hermesMessage))"
                )
            } else {
                // `notifyBotOpenFailure` (`canonical-chat.ts:275-312`): what happened, what to do, the detail.
                lastError = "Could not open \(botDisplayName(bot))’s chat. Try again. (\(error.hermesMessage))"
            }
        }
    }

    /// The tap's tab when the chat the gateway names is open in another tab already: that tab
    /// shows it, so no second tab follows the same chat (§3o.B round 1 left one). The tap's tab
    /// goes, with what was typed in a placeholder; an older chat's tab the tap opened stays only
    /// with the user's words in it, and is read as any chat.
    private func releaseBotPreview(_ copy: BotChatPreview, to other: ChatTab.ID) {
        let onScreen = selectedTabId == copy.tabId
        let words = draft(for: copy.tabId)
        let placeholder = tab(copy.tabId)?.isBotPlaceholder == true
        if placeholder, !words.isEmpty, draft(for: other).isEmpty { setDraft(words, for: other) }
        // What was picked there goes with the bot's chat (§3o.C).
        carryHeldPicks(from: copy.tabId, to: other)
        if placeholder || (copy.created && words.isEmpty && (attachments[copy.tabId] ?? []).isEmpty) {
            closeTab(copy.tabId)
        } else if copy.created {
            Task { [weak self] in await self?.resync(copy.ref) }
        }
        if onScreen {
            select(other)
            chatToShow = other
        }
    }

    /// `session.reclaimed` for an open Bot Chat (`plugin.tsx:656-705`): re-resume it in place with
    /// a background open, which never mints.
    func botChatReclaimed(gatewayId: String, payloadJson: String) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        guard let data = payloadJson.data(using: .utf8),
              let payload = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let stored = payload["stored_session_id"] as? String, !stored.isEmpty
        else { return }
        let ref = SessionRef(gatewayId: gatewayId, sessionId: stored)
        guard let id = bots.chats[ref] ?? botForChat(ref)?.id, let bot = bot(id), tabs.contains(where: { $0.ref == ref }) else { return }
        // A user open while this runs owns the chat now (`generation !== getBotOpenGeneration()`,
        // `plugin.tsx:687-693`): neither retarget nor re-read then (Batch 5 residual 5).
        guard botTasks.chatOpens[bot.id] == nil else { return }
        let generation = botTasks.openGeneration
        Task {
            guard let open = try? await client.openBotChat(gatewayId: gatewayId, profile: bot.name,
                                                           canonicalSessionId: bot.profile.canonicalSession?.id, create: false),
                  isLifecycleActive(lifecycle),
                  botTasks.openGeneration == generation, botTasks.chatOpens[bot.id] == nil
            else { return }
            if open.sessionId == ref.sessionId {
                await resync(ref)
            } else {
                // A new lineage tip: the open tab follows it in place, without navigating
                // (`$openBotChat.set({… openedSessionId: opened.openedId})`, `plugin.tsx:688-699`; review P3-10).
                let tip = SessionRef(gatewayId: gatewayId, sessionId: open.sessionId)
                bots.chats[tip] = bot.id
                bots.chats[ref] = nil
                retargetTabs(ref, to: open.sessionId, title: Self.botChatTitle)
            }
        }
    }

    // MARK: - Composer

    /// The roster's `@` completions for the word after `@` in `tab`'s composer.
    func botMentionCompletions(_ word: String, in tab: ChatTab) -> [BotMentionItem] {
        BotRules.mentionCompletions(query: word, roster: botRoster, live: ProfileScope(gatewayId: tab.gatewayId, profile: tab.profile))
    }

    /// How often a send may wait for a cold roster read (review P3-4).
    static let coldRosterRetry: TimeInterval = LiveSync.coldRosterRetry

    /// Run the draft through the Bots middleware (`plugin.tsx:761-899`); `nil` sends it unchanged.
    /// A cold roster is read first (`:815-823`), at most once per `coldRosterRetry`, so a gateway
    /// that keeps failing does not hold up every send with an `@word` (file paths included).
    func applyBotMiddleware(_ text: String, in tab: ChatTab) async -> String? {
        guard !isShutDown else { return nil }
        let lifecycle = lifecycleGeneration
        let live = ProfileScope(gatewayId: tab.gatewayId, profile: tab.profile)
        if BotRules.hasMentionToken(text), bots.rosters.values.allSatisfy({ $0.value == nil }),
           botTasks.lastColdRead.map({ Date().timeIntervalSince($0) >= Self.coldRosterRetry }) ?? true {
            botTasks.lastColdRead = Date()
            await refreshBotRosters()
            guard isLifecycleActive(lifecycle), gateway(tab.gatewayId) != nil else { return nil }
        }
        guard let out = BotRules.middleware(text, roster: botRoster, live: live, onCanonicalChat: isBotChat(tab)) else { return nil }
        // Desktop says so in a toast (`host.notify`); here the window's notice banner.
        if out.compacted { lastNotice = BotRules.neverResetsNotice }
        return out.text
    }

    /// The palette's "New bot…" (`plugin.tsx:738-752`): desktop points at the Bots pane's button;
    /// here the pane is also brought up.
    func newBotFromPalette() {
        setSidebarMode(.bots)
        lastNotice = BotRules.createFirstHint
    }

    // MARK: - Create, edit, duplicate, delete

    func requestBotEditor(_ request: BotEditorRequest) {
        guard opensSheetsNow else { return }
        bots.editor = request
    }

    func requestDeleteBot(_ bot: RosterBot) {
        requestConfirmation(.deleteBot(bot.scope, title: botDisplayName(bot)))
    }

    /// The editor's snapshot of a bot (`profiles.describe`): its SOUL, description and model.
    func botDetails(_ bot: RosterBot) async -> ProfileDetails? {
        try? await client.describeProfile(gatewayId: bot.gatewayId, name: bot.name)
    }

    /// Create a bot (`create-dialog.tsx:497-729`): the profile with its composed SOUL, its look in
    /// `ui_meta`, then its Bot Chat with the intro turn (skipped when no provider is
    /// ready, `:657-665`).
    func createBot(_ form: BotForm) async -> BotSaveResult {
        guard !isShutDown else { return .failed(HermesError.NotConnected.message) }
        let lifecycle = lifecycleGeneration
        let slug = botProfileSlug(name: form.name)
        guard !slug.isEmpty else { return .failed("Give the bot a name.") }
        guard isConnected(form.gatewayId) else { return .failed(HermesError.NotConnected.message) }
        if botRoster.contains(where: { $0.gatewayId == form.gatewayId && $0.name == slug }) {
            return .failed("An agent named “\(slug)” already exists.")
        }
        let roster = botRoster.filter { $0.gatewayId == form.gatewayId }
        // Keep the user's typed display name verbatim while the profile id uses its lowercase slug.
        let typed = form.name.trimmingCharacters(in: .whitespacesAndNewlines)
        let title = typed
        let soul = BotRules.composeSoul(name: slug, title: title, description: form.description, customSoul: form.soul,
                                        roster: roster, serverInjects: bots.protocolInjected[form.gatewayId] ?? false)
        let botId = "\(form.gatewayId)::\(slug)"
        // From before the first await: the roster may list the new row (poll, `sessions.changed`)
        // and a click open its chat while this is still on its way (Batch 5 residual 3).
        botTasks.introWanted.insert(botId)
        defer { botTasks.introWanted.remove(botId) }
        do {
            _ = try await client.createProfile(gatewayId: form.gatewayId, request: ProfileCreateRequest(
                name: slug, description: form.description.trimmingCharacters(in: .whitespacesAndNewlines), soul: soul,
                model: form.model.isEmpty ? nil : form.model, provider: form.provider.isEmpty ? nil : form.provider))
        } catch {
            return .failed(error.hermesMessage)
        }
        guard isLifecycleActive(lifecycle), gateway(form.gatewayId) != nil else { return .failed("Cancelled.") }
        // The Advanced picks, best-effort: the profile exists either way and Edit Bot can finish
        // the job (`create-dialog.tsx:565-578`).
        if let picks = form.capabilities {
            _ = await saveBotCapabilityPicks(gatewayId: form.gatewayId, profile: slug, picks: picks)
            guard isLifecycleActive(lifecycle), gateway(form.gatewayId) != nil else { return .failed("Cancelled.") }
        }
        let look = BotMetaPatch(title: title.isEmpty ? nil : title, color: form.color, shape: form.shape,
                                custom: form.shape != nil || form.color != nil ? true : nil, imageKind: "shape",
                                created: Date().timeIntervalSince1970 * 1000)
        let lookOutcome = try? await client.saveBotMeta(gatewayId: form.gatewayId, name: slug, patch: look)
        let lookWarning: String? = switch lookOutcome {
        case .some(.persisted), .some(.unsupported): nil
        case .some(.unreachable(let message)): "appearance (\(message))"
        case .some(.failed), .none: "appearance"
        }
        guard isLifecycleActive(lifecycle), gateway(form.gatewayId) != nil else { return .failed("Cancelled.") }
        let problem = await client.botRuntimeProblem(gatewayId: form.gatewayId, profile: slug)
        guard isLifecycleActive(lifecycle), gateway(form.gatewayId) != nil else { return .failed("Cancelled.") }
        if problem != nil { botTasks.introWanted.remove(botId) }
        var madeProfile = BotRules.titled(slug, title: title)
        var madeMeta = madeProfile.botMeta ?? BotMeta()
        madeMeta.title = title.isEmpty ? nil : title
        madeMeta.color = form.color
        madeMeta.shape = form.shape
        madeMeta.custom = form.shape != nil || form.color != nil
        madeMeta.imageKind = "shape"
        madeProfile.botMeta = madeMeta
        let made = RosterBot(gatewayId: form.gatewayId, gatewayName: gateway(form.gatewayId)?.name ?? form.gatewayId,
                             profile: madeProfile)
        let shown = title.isEmpty ? BotRules.displayName(made, remote: false) : title
        let baseNotice = problem == nil ? "Bot “\(shown)” created"
            : "Bot “\(shown)” created. No model provider is ready for it yet, so it skipped its introduction. Pick a provider and model in Edit Bot."
        lastNotice = lookWarning.map { "\(baseNotice) Some details could not be saved: \($0)." } ?? baseNotice
        // The chat opens through the one entry point, registered before the roster can show the new
        // row, so a click on that row joins this open instead of starting a second one that would
        // make (and kick off) a second chat (review P2-1; desktop `createCanonicalChat`).
        await openBotChat(made, kickoff: problem == nil)
        guard isLifecycleActive(lifecycle), gateway(form.gatewayId) != nil else { return .failed("Cancelled.") }
        await refreshBotRoster(gatewayId: form.gatewayId)
        return .done
    }

    /// Save the edit sheet (`edit-profile-dialog.tsx:110-170`): the look through the CAS write, the
    /// description, SOUL and model with `profiles.configure`
    /// (desktop writes the description with `cli.exec`; this app never does, owner decision).
    func saveBot(_ bot: RosterBot, form: BotForm, original: BotForm, confirmModel: Bool = false) async -> BotSaveResult {
        guard !isShutDown, gateway(bot.gatewayId) != nil else { return .failed(HermesError.NotConnected.message) }
        let lifecycle = lifecycleGeneration
        let key = bot.id
        bots.busy.insert(key)
        defer { bots.busy.remove(key) }
        var problems: [String] = []
        let trimmedName = form.name.trimmingCharacters(in: .whitespacesAndNewlines)
        let titleChanged = !bot.isDefault && trimmedName != original.name.trimmingCharacters(in: .whitespacesAndNewlines)
        let lookChanged = form.color != original.color || form.shape != original.shape
        if titleChanged || lookChanged {
            // Only what the editor changed is written; the merge keeps every other stored value.
            let patch = BotMetaPatch(title: titleChanged ? trimmedName : nil,
                                     color: form.color != original.color ? (form.color ?? "") : nil,
                                     shape: form.shape != original.shape ? (form.shape ?? "") : nil,
                                     custom: lookChanged ? (form.shape != nil || form.color != nil ? true : nil) : nil,
                                     imageKind: lookChanged ? "shape" : nil)
            let outcome = try? await client.saveBotMeta(gatewayId: bot.gatewayId, name: bot.name, patch: patch)
            guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return .failed("Cancelled.") }
            switch outcome {
            case .some(.persisted), .some(.unsupported): break
            case .some(.failed), .none: problems.append("its look")
            case .some(.unreachable(let message)): return .failed("\(bot.gatewayName) did not answer: \(message)")
            }
        }
        var request = ProfileConfigureRequest(confirmExpensiveModel: confirmModel)
        if form.description != original.description { request.description = form.description.trimmingCharacters(in: .whitespacesAndNewlines) }
        if form.soul != original.soul { request.soul = form.soul }
        if (form.model, form.provider) != (original.model, original.provider), !form.model.isEmpty, !form.provider.isEmpty {
            request.model = form.model
            request.provider = form.provider
        }
        if request.description != nil || request.soul != nil || request.model != nil {
            do {
                let outcome = try await client.configureProfile(gatewayId: bot.gatewayId, name: bot.name, request: request)
                guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return .failed("Cancelled.") }
                if outcome.confirmRequired { return .confirmModel(outcome.confirmMessage ?? "Switch to \(form.model)?") }
                let failed = outcome.applied.filter { !$0.value }.map(\.key).sorted()
                if !failed.isEmpty { problems.append(failed.joined(separator: ", ")) }
            } catch {
                guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return .failed("Cancelled.") }
                problems.append(error.hermesMessage)
            }
        }
        if let picks = form.capabilities, let problem = await saveBotCapabilityPicks(gatewayId: bot.gatewayId, profile: bot.name, picks: picks) {
            guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return .failed("Cancelled.") }
            problems.append("its tools, skills or MCP servers (\(problem))")
        }
        guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return .failed("Cancelled.") }
        await refreshBotRoster(gatewayId: bot.gatewayId)
        guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return .failed("Cancelled.") }
        if problems.isEmpty {
            let shown = !bot.isDefault && !trimmedName.isEmpty ? trimmedName : botDisplayName(bot)
            lastNotice = "\(shown) updated"
            return .done
        }
        return .failed("Some of it was not saved: \(problems.joined(separator: "; ")).")
    }

    /// Hide or show a bot in the roster (`hidden-bots.ts`): display only; it keeps working and stays
    /// mentionable. Hiding the selected bot moves the selection on.
    func setBotHidden(_ bot: RosterBot, _ hidden: Bool) async {
        guard !isShutDown, gateway(bot.gatewayId) != nil else { return }
        let lifecycle = lifecycleGeneration
        await writeBotFlag(bot, BotMetaPatch(hidden: hidden)) { $0.hidden = hidden }
        guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return }
        if hidden, preferences.selectedBot == bot.id,
           let next = BotRules.ordered(botRoster).first(where: { !$0.isHidden && $0.id != bot.id }) {
            updatePreferences { $0.selectedBot = next.id }
        }
    }

    /// Pin to the top of the roster (`isBotPinned`, saved in `ui_meta` like every bot setting).
    func setBotPinned(_ bot: RosterBot, _ pinned: Bool) async {
        await writeBotFlag(bot, BotMetaPatch(pinned: pinned)) { $0.pinned = pinned }
    }

    /// Paint at once, write through the CAS path, put it back if the gateway did not take it.
    private func writeBotFlag(_ bot: RosterBot, _ patch: BotMetaPatch, _ change: (inout BotMeta) -> Void) async {
        guard !isShutDown, gateway(bot.gatewayId) != nil else { return }
        let lifecycle = lifecycleGeneration
        let before = bot.profile.botMeta
        updateRosterMeta(bot) { meta in change(&meta) }
        bots.busy.insert(bot.id)
        defer { bots.busy.remove(bot.id) }
        let outcome = try? await client.saveBotMeta(gatewayId: bot.gatewayId, name: bot.name, patch: patch)
        guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return }
        guard case .some(.persisted) = outcome else {
            updateRosterMeta(bot) { $0 = before ?? BotMeta() }
            lastError = "\(botDisplayName(bot)) could not be updated on \(bot.gatewayName)."
            return
        }
        scheduleBotRosterRefresh(bot.gatewayId)
    }

    private func updateRosterMeta(_ bot: RosterBot, _ change: (inout BotMeta) -> Void) {
        guard var profiles = bots.rosters[bot.gatewayId]?.value, let i = profiles.firstIndex(where: { $0.name == bot.name }) else { return }
        var meta = profiles[i].botMeta ?? BotMeta()
        change(&meta)
        profiles[i].botMeta = meta
        bots.rosters[bot.gatewayId] = .loaded(profiles)
        if bot.gatewayId == activeGateway?.id {
            syncShareDestinationSnapshot()
        }
    }

    /// Duplicate a bot (`profile-ops.ts:346-415`): its profile cloned under the first free
    /// `<name>-N`, its look with a "(copy)" title.
    func duplicateBot(_ bot: RosterBot) async {
        guard !isShutDown, isConnected(bot.gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        bots.busy.insert(bot.id)
        defer { bots.busy.remove(bot.id) }
        let taken = botRoster.filter { $0.gatewayId == bot.gatewayId }.map(\.name)
        guard let name = duplicateProfileName(base: bot.name, taken: taken) else {
            lastError = "No free name for the duplicate."
            return
        }
        let description = await botDetails(bot)?.description ?? bot.profile.description ?? ""
        guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return }
        do {
            _ = try await client.createProfile(gatewayId: bot.gatewayId, request: ProfileCreateRequest(name: name, description: description, cloneFrom: bot.name))
        } catch {
            guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return }
            lastError = "Could not duplicate \(botDisplayName(bot)): \(error.hermesMessage)"
            return
        }
        guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return }
        if let meta = bot.meta {
            let title = meta.title.map { $0.isEmpty ? "" : "\($0) (copy)" } ?? ""
            let look = BotMetaPatch(title: title, description: meta.description, color: meta.color, shape: meta.shape, custom: meta.custom,
                                    hidden: meta.hidden, pinned: meta.pinned, imageKind: meta.imageKind)
            _ = try? await client.saveBotMeta(gatewayId: bot.gatewayId, name: name, patch: look)
            guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return }
        }
        lastNotice = "Duplicated \(botDisplayName(bot)) as “\(name)”."
        await refreshBotRoster(gatewayId: bot.gatewayId)
    }

    /// Delete a bot's profile for good, after the confirmation sheet (`profile-ops.ts:436-511`):
    /// REST only. Its tabs close, its marks go, and a selection of it moves to the gateway's default.
    func deleteBot(_ scope: ProfileScope, title: String) async {
        guard !isShutDown, gateway(scope.gatewayId) != nil else { return }
        let lifecycle = lifecycleGeneration
        let id = "\(scope.gatewayId)::\(scope.profile)"
        bots.busy.insert(id)
        defer { bots.busy.remove(id) }
        do {
            let outcome = try await client.deleteProfile(gatewayId: scope.gatewayId, name: scope.profile)
            guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
            lastNotice = outcome.alreadyAbsent ? "“\(title)” was already deleted."
                : outcome.settlementPending ? "“\(title)” was deleted; finish it on the gateway host with: \(outcome.retryCommand ?? "hermes profile delete \(scope.profile) --yes")"
                : "Deleted “\(title)”."
        } catch {
            guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
            lastError = "Could not delete “\(title)”: \(error.hermesMessage)"
            return
        }
        bots.unread.remove(id)
        bots.avatars[id] = nil
        bots.routines[id] = nil
        bots.routineErrors[id] = nil
        botTasks.watermarks[id] = nil
        botTasks.avatarsAsked.remove(id)
        for tab in tabs where tab.gatewayId == scope.gatewayId && tab.profile == scope.profile { closeTab(tab.id) }
        bots.chats = bots.chats.filter { $0.value != id }
        if preferences.selectedBot == id {
            updatePreferences { $0.selectedBot = "\(scope.gatewayId)::default" }
        }
        await refreshBotRoster(gatewayId: scope.gatewayId)
        guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
        await refreshSidebar(gatewayId: scope.gatewayId, userInitiated: true)
    }

    // MARK: - Routines

    /// The bot the Routines pane follows: the one whose chat is focused, else the selected one
    /// (desktop `$focusedBotOwner`, `cron.tsx`).
    var routinesOwner: RosterBot? {
        guard preferences.sidebarMode == .bots else { return nil }
        if let tab = focusedTab, let bot = bot("\(tab.gatewayId)::\(tab.profile)") { return bot }
        return selectedBot
    }

    func loadRoutines(_ bot: RosterBot) async {
        guard !isShutDown, isConnected(bot.gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        if bots.routines[bot.id]?.value == nil { bots.routines[bot.id] = .loading }
        do {
            let list = try await client.botRoutines(gatewayId: bot.gatewayId, profile: bot.name)
            guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return }
            bots.routines[bot.id] = .loaded(routineJobsForBot(list: list, bot: bot.name))
            bots.routineTotals[bot.id] = list.jobs.count
        } catch {
            guard isLifecycleActive(lifecycle), gateway(bot.gatewayId) != nil else { return }
            // A failed refresh keeps the last good list (`selectRoutineJobs`, `cron.tsx:205-220`).
            if bots.routines[bot.id]?.value == nil { bots.routines[bot.id] = .failed(error.hermesMessage) }
        }
    }

    func clearRoutineError(for botId: String) {
        bots.routineErrors[botId] = nil
    }

    /// Pause, resume or remove (remove only after the confirmation sheet), then re-read the list.
    func routineAction(_ scope: ProfileScope, jobId: String, action: RoutineAction) async {
        guard !isShutDown, gateway(scope.gatewayId) != nil else { return }
        let lifecycle = lifecycleGeneration
        let botId = "\(scope.gatewayId)::\(scope.profile)"
        bots.routineErrors[botId] = nil
        bots.routinesBusy.insert(jobId)
        defer { bots.routinesBusy.remove(jobId) }
        do {
            _ = try await client.botRoutineAction(gatewayId: scope.gatewayId, profile: scope.profile, jobId: jobId, action: action)
        } catch {
            guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
            bots.routineErrors[botId] = "Could not update the routine: \(error.hermesMessage)"
        }
        guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
        if let bot = bot(botId) { await loadRoutines(bot) }
    }

    func requestDeleteRoutine(_ bot: RosterBot, job: RoutineJob) {
        requestConfirmation(.deleteRoutine(bot.scope, jobId: job.jobId, title: routineTitle(job: job)))
    }
}
