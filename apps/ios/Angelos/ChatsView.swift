import HermesCore
import SwiftUI

/// The Chats tab: the chosen gateway's chats for its selected profile (or every gateway's, when
/// the owner picks All Gateways in the `GatewaySwitch`), newest first, under its pinned ones,
/// with its cron jobs at the end; and the chat the owner opened on top. The Mac kept many chats
/// open as tabs; the phone shows one, and closes the others once nothing waits on them
/// (`showingChats`).
struct ChatsView: View {
    var body: some View {
        ChatStack(id: "chats") { ChatsList() }
    }
}

private struct ChatsList: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.showChat) private var showChat
    @Environment(\.pushRoute) private var pushRoute
    @Environment(\.openKanbanTab) private var openKanbanTab
    @State private var query = ""
    @State private var pollingBots = false
    @State private var routinesOf: RosterBot?

    var body: some View {
        content
            .navigationTitle("Chats")
            .searchable(text: $query, prompt: "Search chats")
            .onChange(of: query) { _, text in model.search(text) }
            // A search under way follows the switch to the gateways it now lists.
            .onChange(of: model.listedGateways.map(\.id)) { if model.isSearching { model.search(query) } }
            .gatewaySwitch(profiles: true)
            .toolbar {
                ToolbarItem(placement: .primaryAction) {
                    Menu {
                        Button("All bots", systemImage: "person.2") { pushRoute?(.allBots) }
                        Button("New Bot", systemImage: "plus") { model.requestNewBot() }
                            .disabled(model.newBotGatewayId == nil || !model.opensSheetsNow)
                        Divider()
                        Button("Archived Chats", systemImage: "archivebox") { pushRoute?(.archivedChats) }
                            .disabled(!model.canShowArchivedChats)
                        Button("Refresh", systemImage: "arrow.clockwise") {
                            Task {
                                await model.refreshAllSidebars()
                                await model.refreshBotRosters()
                            }
                        }
                        PaletteMenuItem()
                    } label: {
                        Label("More", systemImage: "ellipsis")
                    }
                }
                // Its own item: in a group with More, iOS folds both into an overflow when the top
                // bar is short of room (a long gateway or profile name at the left).
                ToolbarItem(placement: .primaryAction) {
                    newChatButton
                }
            }
            .sheet(item: $routinesOf) { bot in
                BotRoutinesSheet(botId: bot.id)
            }
            .onAppear {
                if !pollingBots {
                    pollingBots = true
                    model.botsPaneShown(true)
                }
            }
            .onDisappear {
                if pollingBots {
                    pollingBots = false
                    model.botsPaneShown(false)
                }
            }
            // Move to Project lists the profile's projects: have them before a menu asks.
            .task(id: connectedIds) {
                for id in connectedIds where model.projectTrees[ProfileScope(gatewayId: id, profile: model.selectedProfile(for: id))] == nil {
                    await model.refreshProjects(gatewayId: id)
                }
            }
    }

    private var connectedIds: [String] {
        model.gateways.map(\.id).filter { model.isConnected($0) }
    }

    @ViewBuilder
    private var content: some View {
        if model.gateways.isEmpty {
            ContentUnavailableView("No Gateways", systemImage: "server.rack",
                                   description: Text("Add a gateway in Settings to see its chats."))
        } else if model.isSearching {
            List {
                ForEach(model.listedGateways) { gateway in
                    SearchResultsSection(gateway: gateway)
                }
                .monoListRows()
            }
            .monoListBackground()
        } else {
            let listed = model.listedGateways
            List {
                if model.shouldShowChatsBotRow {
                    Section {
                        BotsRowStrip(
                            items: model.chatBotRowItems(),
                            onRoutines: { routinesOf = $0 }
                        )
                        .listRowInsets(EdgeInsets())
                        .listRowBackground(Color.clear)
                        .listRowSeparator(.hidden)
                    }
                }
                let kanbanNeeds = model.kanban.needs
                if !kanbanNeeds.isEmpty {
                    Section {
                        ForEach(Array(kanbanNeeds.prefix(3)), id: \.key) { KanbanNeedRow(need: $0) }
                        if kanbanNeeds.count > 3 {
                            Button("View all \(kanbanNeeds.count)") { openKanbanTab?() }
                                .font(AppFont.ui(.subheadline, .semibold)).foregroundStyle(AppTheme.accent)
                        }
                    } header: { Text("Kanban · Needs you").font(AppFont.footnote) }
                    .monoListRows()
                }
                ForEach(listed) { gateway in
                    let draftItems = model.draftRows(for: gateway.id)
                    if !draftItems.isEmpty {
                        Section {
                            ForEach(draftItems, id: \.id) { row in
                                Button {
                                    if let tabId = model.reopenDraft(id: row.id) {
                                        showChat?(tabId)
                                    }
                                } label: {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(row.title)
                                            .font(AppFont.body)
                                            .foregroundStyle(AppTheme.text)
                                            .lineLimit(1)
                                        if !row.preview.isEmpty {
                                            Text(row.preview)
                                                .font(AppFont.footnote)
                                                .foregroundStyle(AppTheme.muted)
                                                .lineLimit(1)
                                        }
                                        Text(row.subtitle)
                                            .font(AppFont.caption)
                                            .foregroundStyle(AppTheme.muted)
                                            .lineLimit(1)
                                    }
                                    .padding(.vertical, 4)
                                }
                                .swipeActions(edge: .trailing, allowsFullSwipe: true) {
                                    Button("Discard draft", role: .destructive) {
                                        model.discardDraft(id: row.id)
                                    }
                                }
                            }
                        } header: {
                            Text(draftSectionTitle())
                                .font(AppFont.footnote)
                        }
                    }
                    Section {
                        GatewayChatRows(gateway: gateway)
                    } header: {
                        // One gateway: its switch and profile filter sit in the top bar instead.
                        if listed.count > 1 {
                            GatewaySectionHeader(gateway: gateway)
                                .font(AppFont.footnote)
                                // Tight to the rows: the default header padding left a band of empty space.
                                .listRowInsets(EdgeInsets(top: 0, leading: 20, bottom: 6, trailing: 20))
                        }
                    }
                }
                .monoListRows()
            }
            .listSectionSpacing(.compact)
            .monoListBackground()
            .refreshable {
                await model.refreshAllSidebars()
                await model.refreshBotRosters()
            }
        }
    }

    @ViewBuilder
    private var newChatButton: some View {
        let gateways = model.listedGateways
        if gateways.count > 1 {
            Menu {
                ForEach(gateways) { gateway in
                    Button(gateway.name) { start(gateway.id) }
                }
            } label: {
                Label("New chat", systemImage: "square.and.pencil")
            }
        } else {
            Button("New chat", systemImage: "square.and.pencil") {
                if let gateway = gateways.first { start(gateway.id) }
            }
            .disabled(gateways.isEmpty)
        }
    }

    private func start(_ gatewayId: String) {
        if let tabId = model.startChat(gatewayId: gatewayId) { showChat?(tabId) }
    }
}

extension View {
    /// The `GatewaySwitch` at the top left, when there is more than one gateway. With
    /// `profiles`, the shown gateway's `ProfileFilter` follows it, when one gateway is listed and
    /// it serves several profiles (with All Gateways each section header carries its own). Both
    /// sit in one toolbar item: two items leave a wide gap and crowd out the trailing buttons.
    func gatewaySwitch(profiles: Bool = false) -> some View {
        modifier(GatewaySwitchItem(profiles: profiles))
    }
}

/// Picks which profile's chats (and projects) a gateway lists. The default profile is Hermes.
struct ProfileFilter: View {
    @Environment(HermesAppModel.self) private var model
    let gateway: GatewayConfig

    var body: some View {
        let selected = model.selectedProfile(for: gateway.id)
        let label = model.profileLabel(selected, gatewayId: gateway.id)
        Menu {
            Picker("Profile", selection: Binding(
                get: { selected },
                set: { model.selectProfile($0, gatewayId: gateway.id) }
            )) {
                ForEach(model.profiles(for: gateway.id), id: \.name) { profile in
                    Text(model.profileLabel(profile.name, gatewayId: gateway.id)).tag(profile.name)
                }
            }
        } label: {
            HStack(spacing: 4) {
                Text(label)
                    .lineLimit(1)
                    // Room for the trailing buttons: a long profile name truncates.
                    .frame(maxWidth: 96)
                Image(systemName: "chevron.down")
                    .font(AppFont.symbol(.caption, .semibold))
            }
        }
        .accessibilityLabel("Profile")
        .accessibilityValue(label)
    }
}

private struct GatewaySwitchItem: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    let profiles: Bool

    func body(content: Content) -> some View {
        content.toolbar {
            let switches = model.gateways.count > 1
            let listed = model.listedGateways
            let filtered = profiles && listed.count == 1 ? listed.first : nil
            let filters = filtered.map { model.profiles(for: $0.id).count > 1 } ?? false
            if switches || filters {
                ToolbarItem(placement: .topBarLeading) {
                    HStack(spacing: 2) {
                        if switches { GatewaySwitch() }
                        if filters, let gateway = filtered { ProfileFilter(gateway: gateway) }
                    }
                    // A size down from the bar's own, so both names and the trailing buttons fit.
                    .font(AppFont.ui(.subheadline, .medium))
                }
            }
        }
    }
}

/// Picks the gateway whose chats, projects, Telegram chats and bots the tabs show, which also
/// becomes the focused one (where new chats start, marked in Settings), or All Gateways
/// (`listedGateways`).
struct GatewaySwitch: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        Menu {
            Picker("Gateway", selection: Binding<String?>(
                get: { model.sidebarShowsAllGateways ? nil : model.activeGateway?.id },
                set: { id in if let id { model.selectGateway(id: id) } }
            )) {
                ForEach(model.gateways) { gateway in
                    Label(
                        gateway.paused ? "\(gateway.name) (Paused)" : gateway.name,
                        systemImage: gateway.paused ? "pause.circle" : gateway.connectionSystemImage
                    ).tag(gateway.id as String?)
                }
            }
            Divider()
            Toggle("All Gateways", systemImage: "square.stack", isOn: Binding(
                get: { model.sidebarShowsAllGateways },
                set: { model.setSidebarShowsAllGateways($0) }
            ))
        } label: {
            HStack(spacing: 4) {
                Text(model.sidebarShowsAllGateways ? "All Gateways" : model.activeGateway?.name ?? "")
                    .lineLimit(1)
                    .frame(maxWidth: 120)
                Image(systemName: "chevron.down")
                    .font(AppFont.symbol(.caption, .semibold))
            }
        }
        .accessibilityLabel("Gateway")
        .accessibilityValue(model.sidebarShowsAllGateways ? "All Gateways" : model.activeGateway?.name ?? "")
    }
}

/// A gateway's name over its rows, with the profile picker when it serves several.
struct GatewaySectionHeader: View {
    @Environment(HermesAppModel.self) private var model
    let gateway: GatewayConfig
    var showsName = true

    var body: some View {
        let profiles = model.profiles(for: gateway.id)
        HStack(spacing: 6) {
            if showsName {
                Text(gateway.name)
                    .foregroundStyle(gateway.paused ? .secondary : .primary)
            }
            if gateway.paused {
                Text("Paused")
                    .font(AppFont.ui(.caption2, .semibold))
                    .padding(.horizontal, 6)
                    .padding(.vertical, 1)
                    .background(Color.secondary.opacity(0.15), in: Capsule())
                    .foregroundStyle(.secondary)
                    .textCase(nil)
            }
            Spacer()
            if model.loadingSidebar.contains(gateway.id) {
                ProgressView().controlSize(.mini).accessibilityLabel("Loading chats")
            }
            if profiles.count > 1 {
                ProfileFilter(gateway: gateway)
                    .font(AppFont.caption)
                    .textCase(nil)
            }
        }
    }
}

/// Why a gateway lists nothing yet, and what to do about it.
struct GatewayStateRow: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.modalWindowId) private var window
    let gateway: GatewayConfig
    /// Shown when connected and the list is empty.
    let emptyText: String
    let isEmpty: Bool

    var body: some View {
        if case .connected = model.state(for: gateway.id) {
            if isEmpty {
                if model.loadingSidebar.contains(gateway.id) {
                    Label { Text("Loading…") } icon: { ProgressView() }
                        .foregroundStyle(.secondary)
                } else {
                    Text(emptyText).foregroundStyle(.secondary)
                }
            }
        } else {
            DebouncedConnectionView(
                gatewayId: gateway.id,
                isRunning: false,
                transport: gateway.displayTransportHint
            ) { banner in
                switch banner.level {
                case .hidden:
                    EmptyView()
                case .paused:
                    HStack {
                        Label(banner.title, systemImage: banner.systemImage ?? "pause.circle")
                            .foregroundStyle(.secondary)
                        Spacer()
                        Button(banner.actionTitle ?? "Resume") {
                            model.toggleGatewayPaused(id: gateway.id, paused: false)
                        }
                    }
                case .offline:
                    Label(banner.title, systemImage: banner.systemImage ?? "wifi.slash")
                        .foregroundStyle(.secondary)
                case .quiet:
                    Label { Text(banner.title) } icon: { ProgressView().controlSize(.small) }
                        .foregroundStyle(.secondary)
                case .escalated:
                    HStack(spacing: 10) {
                        ProgressView().controlSize(.small)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(banner.title)
                                .font(AppFont.subheadline)
                            if let detail = banner.detail {
                                Text(detail)
                                    .font(AppFont.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(2)
                            }
                        }
                    }
                    .foregroundStyle(.secondary)
                case .failed:
                    RetryRow(message: banner.title, actionTitle: banner.requiresSignIn ? (banner.actionTitle ?? "Sign in") : "Retry") {
                        openOrConnect(signIn: banner.requiresSignIn)
                    }
                case .disconnected:
                    HStack {
                        Text(banner.title)
                            .foregroundStyle(.secondary)
                        Spacer()
                        Button(banner.actionTitle ?? "Connect") {
                            openOrConnect(signIn: banner.requiresSignIn)
                        }
                    }
                }
            }
        }
    }

    private func openOrConnect(signIn: Bool) {
        if signIn { model.presentGatewayEditor(.edit(gatewayId: gateway.id), inWindow: window) }
        else { Task { await model.connect(gatewayId: gateway.id, interactive: true) } }
    }
}

/// One gateway's rows: its pinned chats (every profile) first, each marked with a pin as in
/// Messages and Mail, then the selected profile's other chats, and a row that opens its cron jobs.
private struct GatewayChatRows: View {
    @Environment(HermesAppModel.self) private var model
    let gateway: GatewayConfig

    var body: some View {
        let groups = model.sidebar[gateway.id] ?? []
        let pinned = model.pinnedRows(gatewayId: gateway.id)
        let sessions = model.chatListSessions(gatewayId: gateway.id)
        GatewayStateRow(gateway: gateway, emptyText: "No chats yet.", isEmpty: pinned.isEmpty && sessions.isEmpty)
        if let error = model.selectedProfileSessions(gatewayId: gateway.id)?.error {
            Label(error, systemImage: "exclamationmark.triangle")
                .font(AppFont.footnote)
                .foregroundStyle(.secondary)
        }
        ForEach(pinned) { row in
            SessionListRow(gatewayId: gateway.id, profile: row.profile, session: row.session,
                           detail: detail(row, showsProfile: groups.count > 1), showsPin: true)
        }
        ForEach(sessions, id: \.sessionId) { session in
            SessionListRow(gatewayId: gateway.id, profile: session.profile, session: session)
        }
        let jobs = model.cronJobEntries(gatewayId: gateway.id)?.count ?? 0
        let runs = CronSessionRow.rows(groups).count
        if jobs > 0 || runs > 0 {
            NavigationLink(value: ChatRoute.cronJobs(gatewayId: gateway.id)) {
                HStack {
                    Label("Cron Jobs", systemImage: "clock.arrow.circlepath")
                    Spacer()
                    Text("\(jobs > 0 ? jobs : CronJobGroup.groups(CronSessionRow.rows(groups)).count)")
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                }
            }
        }
    }

    private func detail(_ row: PinnedRow, showsProfile: Bool) -> String? {
        let platform = row.isMessaging ? sessionSourceLabel(source: row.session.source) : nil
        let parts = [showsProfile ? row.profile : nil, platform].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}

/// One gateway's search hits, with its own loading, error (Retry) and empty states.
private struct SearchResultsSection: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.showChat) private var showChat
    let gateway: GatewayConfig

    var body: some View {
        Section(titled: gateway.name) {
            switch model.searchResults[gateway.id] {
            case .none:
                Text(model.isConnected(gateway.id) ? "Not searched." : "Offline: not searched.")
                    .foregroundStyle(.secondary)
            case .loading:
                Label { Text("Searching…") } icon: { ProgressView() }
                    .foregroundStyle(.secondary)
            case .failed(let message):
                RetryRow(message: message) { model.retrySearch(gatewayId: gateway.id) }
            case .loaded(let hits):
                if hits.isEmpty {
                    Text("No chats match “\(model.searchQuery.trimmingCharacters(in: .whitespaces))”.")
                        .foregroundStyle(.secondary)
                }
                ForEach(hits) { hit in
                    let ref = SessionRef(gatewayId: gateway.id, sessionId: hit.sessionId)
                    Button {
                        if let tabId = model.openChat(ref, profile: hit.profile, title: hit.title) { showChat?(tabId) }
                    } label: {
                        SearchHitRow(hit: hit, title: model.title(for: ref, fallback: hit.title))
                    }
                    .foregroundStyle(.primary)
                    .contextMenu {
                        SessionMenuItems(target: model.target(ref, profile: hit.profile, title: hit.title), archived: hit.archived)
                    }
                }
            }
        }
    }
}

struct SearchHitRow: View {
    let hit: SessionSearchHit
    let title: String

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
                Text(title).lineLimit(1)
                if hit.archived {
                    Pill(text: "Archived", systemImage: "archivebox", menu: false)
                }
            }
            Text(Self.marked(hit.snippet))
                .font(AppFont.subheadline)
                .foregroundStyle(.secondary)
                .lineLimit(2)
            Text(subtitle)
                .font(AppFont.caption)
                .foregroundStyle(.tertiary)
                .lineLimit(1)
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }

    private var subtitle: String {
        var parts = [hit.profile]
        if let at = hit.lastActive ?? hit.startedAt, at > 0 {
            parts.append(RelativeTime.string(for: Date(timeIntervalSince1970: TimeInterval(at))))
        }
        if let role = hit.role {
            let article = role.first.map { "aeiou".contains($0.lowercased()) } == true ? "an" : "a"
            parts.append("matched in \(article) \(role) message")
        }
        return parts.joined(separator: " · ")
    }

    /// The gateway marks each match as `>>>word<<<`: show the word in bold instead: the Bold face
    /// in text of `style`, which SwiftUI's bold for the intent leaves as it is.
    static func marked(_ snippet: String, style: AppTextStyle = .subheadline) -> AttributedString {
        var out = AttributedString()
        var rest = Substring(snippet)
        while let open = rest.range(of: ">>>") {
            out += AttributedString(String(rest[..<open.lowerBound]))
            let after = rest[open.upperBound...]
            guard let close = after.range(of: "<<<") else {
                rest = after
                break
            }
            var match = AttributedString(String(after[..<close.lowerBound]))
            match.inlinePresentationIntent = .stronglyEmphasized
            match[AttributeScopes.SwiftUIAttributes.FontAttribute.self] = AppFont.ui(style, .bold)
            match.foregroundColor = .primary
            out += match
            rest = after[close.upperBound...]
        }
        out += AttributedString(String(rest))
        return out
    }
}

// MARK: - Horizontal Bots Row

/// The horizontal row of 60 pt bot balls on Chats (spec §4, `bots-ios` mockup):
/// pinned first, then latest activity, never reordered by live states, with a trailing `+ New` ball.
private struct BotsRowStrip: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let items: [BotRowItem]
    let onRoutines: (RosterBot) -> Void

    var body: some View {
        ComposerScrollRow(margin: 0) {
            HStack(alignment: .top, spacing: 14) {
                ForEach(items) { item in
                    BotRowCell(item: item, onRoutines: { onRoutines(item.bot) })
                }
                NewBotRowCell()
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .animation(reduceMotion ? nil : Motion.bounce, value: items.map(\.id))
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Bots")
    }
}

private struct BotRowCell: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.showChat) private var showChat
    @ScaledMetric(relativeTo: .caption) private var cellWidth: CGFloat = 66
    let item: BotRowItem
    let onRoutines: () -> Void

    var body: some View {
        Button(action: open) {
            VStack(spacing: 7) {
                BotBallWithStatus(
                    bot: item.bot,
                    status: item.status,
                    size: 60
                )
                Text(item.displayName)
                    .font(AppFont.ui(.caption, item.isHot ? .medium : .regular))
                    .foregroundStyle(item.isHot ? AppTheme.text : AppTheme.muted)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            .frame(width: cellWidth)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .contextMenu {
            BotMenuItems(bot: item.bot, open: open, showRoutines: onRoutines)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(item.displayName)
        .accessibilityValue(item.status.accessibilitySummary ?? "")
        .accessibilityHint("Opens bot chat. Long press for bot actions.")
    }

    private func open() {
        Task {
            if let tabId = await model.openBotChatTab(item.bot) { showChat?(tabId) }
        }
    }
}

private struct BotBallWithStatus: View {
    let bot: RosterBot
    let status: BotRowStatus
    var size: CGFloat = 60

    var body: some View {
        ZStack {
            BotAvatar(bot: bot, size: size, status: status)
                .overlay(alignment: .topTrailing) {
                    if status.unread {
                        Circle()
                            .fill(AppTheme.text)
                            .frame(width: 8, height: 8)
                            .padding(2.5)
                            .background(AppTheme.window, in: Circle())
                            .offset(x: 2, y: -1)
                    }
                }
                .overlay(alignment: .bottomTrailing) {
                    if status.needsYou {
                        Text("?")
                            .font(AppFont.fixed(10, .bold))
                            .foregroundStyle(AppTheme.window)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(AppTheme.text, in: Capsule())
                            .overlay { Capsule().stroke(AppTheme.window, lineWidth: 2) }
                            .offset(x: 6, y: 4)
                    }
                }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

private struct NewBotRowCell: View {
    @Environment(HermesAppModel.self) private var model
    @ScaledMetric(relativeTo: .caption) private var cellWidth: CGFloat = 66

    var body: some View {
        let enabled = model.newBotGatewayId != nil && model.opensSheetsNow
        Button {
            model.requestNewBot()
        } label: {
            VStack(spacing: 7) {
                ZStack {
                    Circle()
                        .strokeBorder(
                            AppTheme.muted.opacity(0.7),
                            style: StrokeStyle(lineWidth: 1.5, dash: [5, 4])
                        )
                        .frame(width: 60, height: 60)
                    Image(systemName: "plus")
                        .font(AppFont.symbol(.title3, .medium))
                        .foregroundStyle(AppTheme.muted)
                }
                Text("New")
                    .font(AppFont.caption)
                    .foregroundStyle(AppTheme.muted)
                    .lineLimit(1)
            }
            .frame(width: cellWidth)
            .opacity(enabled ? 1 : 0.45)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("New bot")
        .accessibilityHint("Creates a new bot.")
    }
}
