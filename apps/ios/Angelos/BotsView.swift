import HermesCore
import SwiftUI
import UIKit

/// The Bots tab: the chosen gateway's bots (every gateway's with All Gateways, see
/// `GatewaySwitch`; in Hermes Bots, a bot is an agent profile), pinned ones first, then by their
/// latest activity, with an unread dot; hidden bots fold away at the end. A tap opens the bot's
/// one Bot Chat on this tab's stack (found or made, never forked). A long press or a swipe pins,
/// hides, edits, duplicates or deletes it, or shows its routines. New Bot makes one. Ported from
/// Android's `BotsPane`, on the model the Mac app left (`HermesAppModel+Bots.swift`,
/// `HermesAppModel+BotsPhone.swift`).
struct BotsView: View {
    var body: some View {
        ChatStack(id: RootTabKind.chatsStack) { BotsList() }
            .modifier(BotEditorPresenter())
            .modifier(GroupCreatePresenter())
    }
}

extension View {
    /// Runs `show` when the bot editor is asked for (`bots.editor`).
    func onBotEditorRequest(perform show: @escaping () -> Void) -> some View {
        modifier(BotEditorRequestWatcher(show: show))
    }
}

private struct BotEditorRequestWatcher: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    let show: () -> Void

    func body(content: Content) -> some View {
        content.onChange(of: model.bots.editor?.id) { _, id in
            if id != nil { show() }
        }
    }
}

/// The create / edit sheet; the chat of a bot it made opens on `stack`.
struct BotEditorPresenter: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    @Environment(ShownChats.self) private var navigation
    var stack: String = RootTabKind.chatsStack

    func body(content: Content) -> some View {
        content.sheet(item: editor) { request in
            BotEditorSheet(request: request, initial: model.botEditorForm(request)) { tabId in
                navigation.push(.chat(tabId), on: stack)
            }
        }
    }

    private var editor: Binding<BotEditorRequest?> {
        Binding(get: { model.bots.editor }, set: { if $0 == nil { model.dismissBotEditor() } })
    }
}

struct BotsList: View {
    @Environment(HermesAppModel.self) private var model
    /// This list started the roster poll: appear and disappear may come unpaired.
    @State private var polling = false
    @State private var routinesOf: RosterBot?

    var body: some View {
        content
            .navigationTitle("Bots")
            .searchable(text: query, prompt: "Search bots and group chats")
            .toolbar {
                ToolbarItemGroup(placement: .primaryAction) {
                    if model.gateways.count > 1 {
                        GatewaySwitch()
                    }
                    Button("New Bot", systemImage: "plus") { model.requestNewBot() }
                        .disabled(model.newBotGatewayId == nil || !model.opensSheetsNow)
                }
            }
            .sheet(item: $routinesOf) { bot in
                BotRoutinesSheet(botId: bot.id)
            }
            // The roster is read every 5 s while the list shows (desktop's pane, Android's), and
            // at once when it comes on screen.
            .onAppear {
                model.botsListAppeared()
                if !polling {
                    polling = true
                    model.botsPaneShown(true)
                }
            }
            .onDisappear {
                if polling {
                    polling = false
                    model.botsPaneShown(false)
                }
            }
    }

    private var query: Binding<String> {
        Binding(get: { model.bots.query }, set: { model.bots.query = $0 })
    }

    @ViewBuilder
    private var content: some View {
        if model.gateways.isEmpty {
            ContentUnavailableView("No Gateways", systemImage: "server.rack",
                                   description: Text("Add a gateway in Settings to see its bots."))
        } else {
            let layout = model.botRosterGroups()
            let searching = !model.bots.query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            List {
                Group {
                    GroupChatsSection()
                    ForEach(layout.groups) { group in
                        Section {
                            BotGroupRows(group: group) { routinesOf = $0 }
                        } header: {
                            Group {
                                BotGroupHeader(group: group)
                            }
                            .font(AppFont.footnote)
                        }
                    }
                    if !layout.hidden.isEmpty {
                        Section {
                            HiddenBotRows(bots: layout.hidden, showsGateway: model.listedGateways.count > 1) { routinesOf = $0 }
                        }
                    }
                }
                .monoListRows()
            }
            .monoListBackground()
            .overlay {
                if searching, layout.hidden.isEmpty, layout.groups.allSatisfy({ $0.bots.isEmpty }),
                   model.groupListings(matching: model.bots.query).isEmpty {
                    ContentUnavailableView.search(text: model.bots.query)
                }
            }
            .refreshable {
                await model.refreshBotRosters()
                await model.refreshAllGroupRooms()
            }
        }
    }
}

/// A gateway's name over its bots, with a spinner while its roster is first read.
private struct BotGroupHeader: View {
    @Environment(HermesAppModel.self) private var model
    let group: BotRosterGroup

    var body: some View {
        HStack {
            // The switch names the one gateway shown.
            Text(model.listedGateways.count > 1 ? group.title : "Bots")
            Spacer()
            if model.isConnected(group.gatewayId), model.bots.rosters[group.gatewayId]?.isLoading == true {
                ProgressView().controlSize(.mini).accessibilityLabel("Loading bots")
            }
        }
    }
}

/// One gateway's rows: why it lists nothing yet (connecting, a failed read with Retry), its bots
/// (a gateway that is down keeps its last ones, dimmed), or why it has none to show.
private struct BotGroupRows: View {
    @Environment(HermesAppModel.self) private var model
    let group: BotRosterGroup
    let showRoutines: (RosterBot) -> Void

    var body: some View {
        if let gateway = model.gateway(group.gatewayId) {
            if !model.isConnected(gateway.id) {
                GatewayStateRow(gateway: gateway, emptyText: "", isEmpty: false)
            } else {
                switch model.bots.rosters[gateway.id] {
                case .none, .loading:
                    if group.bots.isEmpty {
                        Label { Text("Loading bots…") } icon: { ProgressView() }
                            .foregroundStyle(.secondary)
                    }
                case .failed(let message):
                    RetryRow(message: message) { Task { await model.refreshBotRoster(gatewayId: gateway.id) } }
                case .loaded:
                    EmptyView()
                }
            }
        }
        ForEach(group.bots) { bot in
            BotRow(bot: bot, showRoutines: showRoutines)
        }
        if let note = group.note {
            Text(note)
                .font(AppFont.footnote)
                .foregroundStyle(.secondary)
        }
    }
}

/// The hidden bots of every gateway, folded away; unfolded (for this run only, as on desktop)
/// they show dimmed, and their menus show them again.
private struct HiddenBotRows: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let bots: [RosterBot]
    let showsGateway: Bool
    let showRoutines: (RosterBot) -> Void

    var body: some View {
        let expanded = model.bots.showHidden
        Button {
            // Reduce Motion: the rows and the chevron change in place.
            withAnimation(reduceMotion ? nil : Motion.spring) { model.bots.showHidden.toggle() }
        } label: {
            HStack(spacing: 8) {
                Label("Hidden Bots", systemImage: "eye.slash")
                    .lineLimit(1)
                Spacer()
                Text("\(bots.count)")
                    .font(AppFont.footnote.monospacedDigit())
                    .foregroundStyle(.secondary)
                Image(systemName: "chevron.right")
                    .font(AppFont.symbol(.footnote, .semibold))
                    .foregroundStyle(.tertiary)
                    .rotationEffect(.degrees(expanded ? 90 : 0))
            }
            .contentShape(Rectangle())
        }
        .foregroundStyle(.primary)
        .accessibilityValue(expanded ? "Expanded" : "Collapsed")
        if expanded {
            ForEach(bots) { bot in
                BotRow(bot: bot, detail: showsGateway ? bot.gatewayName : nil, showRoutines: showRoutines)
            }
        }
    }
}

// MARK: - Rows

/// A bot in the list: a tap opens its Bot Chat, a long press shows its actions, a swipe pins,
/// hides or deletes it (Delete asks first). `detail` goes before the time (a gateway's name).
private struct BotRow: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.showChat) private var showChat
    @Environment(\.horizontalSizeClass) private var sizeClass
    let bot: RosterBot
    var detail: String?
    let showRoutines: (RosterBot) -> Void

    var body: some View {
        let usable = bot.reachable && model.isConnected(bot.gatewayId) && !model.bots.busy.contains(bot.id)
        // An iPad has room for the bot's role and model on its row.
        let wide = sizeClass == .regular
        Button(action: open) {
            BotRowLabel(
                bot: bot,
                name: model.botDisplayName(bot),
                detail: detail,
                role: wide ? BotRowLabel.roleText(for: bot) : nil,
                modelName: wide ? bot.profile.model : nil,
                faceStatus: model.botRowStatus(for: bot),
                unread: model.bots.unread.contains(bot.id),
                working: model.bots.opening.contains(bot.id) || model.bots.busy.contains(bot.id)
            )
        }
        .foregroundStyle(.primary)
        .contextMenu {
            BotMenuItems(bot: bot, open: open) { showRoutines(bot) }
        }
        .swipeActions(edge: .leading) {
            if usable {
                Button(bot.isPinned ? "Unpin" : "Pin", systemImage: bot.isPinned ? "pin.slash" : "pin") {
                    Task { await model.setBotPinned(bot, !bot.isPinned) }
                }
                .tint(.orange)
            }
        }
        // A destructive role would take the row away before the question is answered, so Delete
        // is only tinted red, as on a chat's row.
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            if usable {
                if !bot.isDefault, model.hasRestAccess(bot.gatewayId) {
                    Button("Delete", systemImage: "trash") { model.requestDeleteBot(bot) }
                        .tint(.red)
                }
                Button(bot.isHidden ? "Unhide" : "Hide", systemImage: bot.isHidden ? "eye" : "eye.slash") {
                    Task { await model.setBotHidden(bot, !bot.isHidden) }
                }
                .tint(.indigo)
            }
        }
    }

    private func open() {
        Task {
            if let tabId = await model.openBotChatTab(bot) { showChat?(tabId) }
        }
    }
}

/// How a bot shows in the list: an unread dot, its face, its name and when it last spoke, its
/// handle and the start of its last message; on an iPad also its role and model.
private struct BotRowLabel: View {
    let bot: RosterBot
    let name: String
    var detail: String?
    var role: String?
    var modelName: String?
    let faceStatus: BotRowStatus
    let unread: Bool
    let working: Bool

    /// The bot's role: its profile's description, else the one its look keeps.
    static func roleText(for bot: RosterBot) -> String? {
        let text = (bot.profile.description ?? bot.meta?.description ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? nil : text
    }

    var body: some View {
        HStack(alignment: .center, spacing: 10) {
            Circle()
                .fill(unread ? AppTheme.text : Color.clear)
                .frame(width: 8, height: 8)
                .accessibilityHidden(true)
            BotAvatar(bot: bot, size: 40, status: faceStatus)
                .overlay(alignment: .bottomTrailing) {
                    if faceStatus.needsYou {
                        Text("?").font(AppFont.fixed(10, .bold)).foregroundStyle(AppTheme.window)
                            .padding(.horizontal, 5).padding(.vertical, 1)
                            .background(AppTheme.text, in: Capsule())
                            .offset(x: 4, y: 3)
                    }
                }
            VStack(alignment: .leading, spacing: 3) {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    if bot.isPinned {
                        Image(systemName: "pin.fill")
                            .font(AppFont.symbol(.caption2))
                            .foregroundStyle(.orange)
                            .accessibilityLabel("Pinned")
                    }
                    Text(name)
                        .font(AppFont.ui(.body, unread ? .semibold : .regular))
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    if !when.isEmpty {
                        Text(when)
                            .font(AppFont.caption)
                            .foregroundStyle(AppTheme.muted)
                            .lineLimit(1)
                            .fixedSize()
                    }
                }
                HStack(alignment: .center, spacing: 8) {
                    Text(BotRules.subtitle(bot))
                        .font(AppFont.subheadline)
                        .foregroundStyle(AppTheme.muted)
                        .lineLimit(2)
                    Spacer(minLength: 0)
                    if !working, !bot.reachable {
                        Image(systemName: "bolt.horizontal.circle")
                            .foregroundStyle(.secondary)
                            .accessibilityLabel("Offline")
                    }
                }
                if role != nil || modelName != nil {
                    Text([role, modelName].compactMap { $0 }.joined(separator: " · "))
                        .font(AppFont.caption)
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                }
            }
        }
        .opacity(bot.isHidden || !bot.reachable ? 0.55 : 1)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityValue(unread ? "New activity" : bot.isHidden ? "Hidden" : "")
    }

    private var when: String {
        let time = bot.activitySession?.lastActive.flatMap { $0 > 0 ? RelativeTime.string(for: Date(timeIntervalSince1970: $0)) : nil }
        return [detail, time].compactMap { $0 }.joined(separator: " · ")
    }
}

/// A bot's actions: open its chat, edit it, its routines; pin, hide, duplicate, copy its handle;
/// delete it (not the primary bot, after a question). Writes wait while one is under way.
struct BotMenuItems: View {
    @Environment(\.showChat) private var showChat
    @Environment(\.pushRoute) private var pushRoute
    @Environment(HermesAppModel.self) private var model
    let bot: RosterBot
    let open: () -> Void
    let showRoutines: () -> Void

    var body: some View {
        let usable = bot.reachable && model.isConnected(bot.gatewayId) && !model.bots.busy.contains(bot.id)
        let sheets = model.opensSheetsNow
        Section {
            Button("Open Bot Chat", systemImage: "bubble.left.and.bubble.right", action: open)
            Button("New chat with \(model.botDisplayName(bot))", systemImage: "plus") {
                if let id = model.startChat(gatewayId: bot.gatewayId, profile: bot.name) { showChat?(id) }
            }
            Menu("Recent chats", systemImage: "clock") {
                Button("Bot Chat", systemImage: "pin.fill", action: open)
                ForEach(model.otherChats(for: bot).prefix(3), id: \.sessionId) { row in
                    Button(row.title ?? "Untitled chat", systemImage: row.isCronSession ? "clock" : "bubble.left") {
                        if let id = model.openChat(gatewayId: bot.gatewayId, session: row) { showChat?(id) }
                    }
                }
                Button("Show all chats…") { pushRoute?(.botChats(bot.id)) }
            }
            Button("Edit Bot…", systemImage: "pencil") { model.requestBotEditor(.edit(bot)) }
                .disabled(!usable || !sheets)
            Button("Routines", systemImage: "clock.arrow.circlepath", action: showRoutines)
                .disabled(!usable)
            GroupOpenBotScreenButton(bot: bot)
        }
        Section {
            Button(bot.isPinned ? "Unpin" : "Pin", systemImage: bot.isPinned ? "pin.slash" : "pin") {
                Task { await model.setBotPinned(bot, !bot.isPinned) }
            }
            .disabled(!usable)
            Button(bot.isHidden ? "Unhide" : "Hide", systemImage: bot.isHidden ? "eye" : "eye.slash") {
                Task { await model.setBotHidden(bot, !bot.isHidden) }
            }
            .disabled(!usable)
            Button("Duplicate", systemImage: "plus.square.on.square") { Task { await model.duplicateBot(bot) } }
                .disabled(!usable)
            Button("Copy Handle", systemImage: "at") { UIPasteboard.general.string = "@" + BotRules.handle(bot) }
        }
        if !bot.isDefault {
            Section {
                // A profile is deleted over REST: not with a credential that reads no REST (a ticket).
                Button("Delete Bot…", systemImage: "trash", role: .destructive) { model.requestDeleteBot(bot) }
                    .disabled(!usable || !sheets || !model.hasRestAccess(bot.gatewayId))
            }
        }
    }
}

struct BotChatsPage: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.showChat) private var showChat
    let botId: String
    @State private var all = false
    @State private var routines = false

    var body: some View {
        if let bot = model.botRoster.first(where: { $0.id == botId }) {
            let rows = model.otherChats(for: bot)
            List {
                HStack {
                    BotAvatar(bot: bot, size: 64)
                    Text(model.botDisplayName(bot)).font(AppFont.title2)
                }
                Button("Open Bot Chat") { open(bot) }
                Button("New chat", systemImage: "plus") {
                    if let id = model.startChat(gatewayId: bot.gatewayId, profile: bot.name) { showChat?(id) }
                }
                Section {
                    Button("Bot Chat · Main", systemImage: "pin.fill") { open(bot) }
                    ForEach(rows.prefix(all ? rows.count : 3), id: \.sessionId) { row in
                        Button {
                            if let id = model.openChat(gatewayId: bot.gatewayId, session: row) { showChat?(id) }
                        } label: {
                            Label {
                                VStack(alignment: .leading) {
                                    Text(row.title ?? "Untitled chat").lineLimit(1)
                                    if let preview = row.preview {
                                        Text(preview).lineLimit(1).font(AppFont.caption).foregroundStyle(AppTheme.muted)
                                    }
                                }
                            } icon: { Image(systemName: row.isCronSession ? "clock" : "bubble.left") }
                        }
                    }
                } header: {
                    HStack {
                        Text("Chats")
                        Spacer()
                        if !all { Button("Show all (\(rows.count + 1))") { all = true } }
                    }
                } footer: {
                    Text("Each chat has its own context. Memory, skills and routines are shared.")
                }
                Button("Routines") { routines = true }
                Button("Edit Bot…") { model.requestBotEditor(.edit(bot)) }
            }
            .sheet(isPresented: $routines) { BotRoutinesSheet(botId: botId) }
        } else {
            Text("Bot unavailable")
        }
    }

    private func open(_ bot: RosterBot) {
        Task { if let id = await model.openBotChatTab(bot) { showChat?(id) } }
    }
}

// MARK: - Avatar

struct BotAvatar: View {
    let bot: RosterBot
    var size: CGFloat = 40
    var status = BotRowStatus()

    var body: some View {
        let appearance = BotRules.appearance(bot)
        let isStockDefault = BotRowProjection.isStockDefault(bot)
        let palette = BotMarkPalette.resolve(appearance: appearance, isStockDefault: isStockDefault)
        BotFace(palette: palette, status: status, size: size)
        .id(bot.id)
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

extension Path: BotMarkPathSink {}

/// One timeline for this WindowGroup instance, including presented sheets. The frame time is here,
/// where only the faces on screen read it, and not in the environment: a value that changes there on
/// every frame made SwiftUI draw the chat list and the open chat again each time, which left an open
/// menu without a response to taps and lost keys typed into a question.
@MainActor @Observable
private final class FaceClock {
    var visible: Set<UUID> = []
    var time: TimeInterval = 0
}

private extension EnvironmentValues {
    @Entry var faceClock: FaceClock? = nil
}

struct BotFaceTimeline: ViewModifier {
    @State private var clock = FaceClock()

    func body(content: Content) -> some View {
        content
            .environment(\.faceClock, clock)
            .background { FaceTicker(clock: clock) }
    }
}

/// Moves the clock on every frame while a face is on screen. A view of its own, so nothing else is
/// evaluated with it.
private struct FaceTicker: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var phase
    let clock: FaceClock

    var body: some View {
        let active = FaceAnimation.clockActive(visible: phase == .active && !clock.visible.isEmpty,
                                               reduceMotion: reduceMotion)
        TimelineView(.animation(paused: !active)) { context in
            Color.clear
                .onChange(of: context.date, initial: true) { _, date in
                    clock.time = date.timeIntervalSinceReferenceDate
                }
        }
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

private struct BotFace: View {
    let palette: BotMarkPalette
    let status: BotRowStatus
    let size: CGFloat
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.faceClock) private var clock
    @State private var token = UUID()
    @State private var visible = false
    @State private var running = false
    @State private var finished: Date?
    @State private var done = false

    var body: some View {
        Color.clear
            .overlay {
                if visible {
                    FaceCanvas(palette: palette, working: status.working,
                               expression: status.faceExpression(done: done),
                               points: size, reduce: reduceMotion)
                        .onAppear { clock?.visible.insert(token) }
                        .onDisappear { clock?.visible.remove(token) }
                }
            }
            .onGeometryChange(for: Bool.self) { proxy in
                let bounds = CGRect(origin: .zero, size: proxy.size)
                return !bounds.isEmpty && (proxy.bounds(of: .scrollView)?.intersects(bounds) ?? true)
            } action: { visible = $0 }
            .task(id: status.working) {
                if running && !status.working {
                    finished = Date()
                    done = true
                }
                running = status.working
                if running { done = false }
                if done, let finished {
                    try? await Task.sleep(for: .seconds(max(0, 1.6 + finished.timeIntervalSinceNow)))
                    if !Task.isCancelled { done = false }
                }
            }
    }
}

/// Only this leaf reads the frame time. No roster or UniFFI calls on a tick.
private struct FaceCanvas: View {
    let palette: BotMarkPalette
    let working: Bool
    let expression: String
    let points: CGFloat
    let reduce: Bool
    @Environment(\.faceClock) private var clock
    @State private var animation = FaceAnimation()

    var body: some View {
        let pose = animation.pose(shape: palette.shape, seed: palette.seed, gaze: palette.gaze,
                                  expression: expression, working: working, time: reduce ? 0 : clock?.time ?? 0,
                                  reduce: reduce, points: Double(points))
        let (fill, ink) = Self.colors(palette, text: AppTheme.text, window: AppTheme.window)
        var outline = Path()
        BotMarkReplay.silhouette(palette.shape, in: CGRect(x: 0, y: 0, width: 100, height: 100), into: &outline)
        let projection = CGAffineTransform(translationX: 50, y: pose.oy)
            .scaledBy(x: pose.sx, y: pose.sy)
            .rotated(by: pose.roll * .pi / 180)
            .translatedBy(x: -50, y: -pose.oy)
        let silhouette = outline.applying(projection)
        return Canvas { context, size in
            context.scaleBy(x: size.width / 100, y: size.height / 100)
            context.translateBy(x: 50, y: 75)
            context.rotate(by: .degrees(pose.rotation))
            context.translateBy(x: -50, y: -75)
            context.fill(silhouette, with: .color(fill))
            for eye in pose.eyes {
                var local = context
                local.translateBy(x: eye.x, y: eye.y)
                local.rotate(by: .degrees(eye.tilt))
                let p = eye.params
                let box = CGRect(x: -p.w / 2, y: -p.h / 2, width: p.w, height: p.h)
                if p.arc < 1 {
                    local.opacity = 1 - p.arc
                    local.drawLayer { layer in
                        layer.fill(Path(roundedRect: box, cornerRadius: min(p.w, p.h) / 2), with: .color(ink))
                        layer.blendMode = .destinationOut
                        if p.hl > 0 {
                            let r = 1.9 * p.hl
                            let spot = CGRect(x: -p.w * 0.2 - r, y: -p.h * 0.22 - r, width: 2 * r, height: 2 * r)
                            layer.fill(Path(ellipseIn: spot), with: .color(fill))
                        }
                        if p.lid > 0.001 {
                            let x = p.w / 2 + 2, y = p.h * (p.lid - 0.5)
                            let rise = x * tan(p.lidAngle * .pi / 180)
                            var lid = Path()
                            lid.move(to: CGPoint(x: -x, y: -p.h))
                            lid.addLine(to: CGPoint(x: x, y: -p.h))
                            lid.addLine(to: CGPoint(x: x, y: y + rise))
                            lid.addLine(to: CGPoint(x: -x, y: y - rise))
                            lid.closeSubpath()
                            layer.fill(lid, with: .color(fill))
                        }
                    }
                }
                if p.arc > 0 {
                    local.opacity = p.arc
                    var arc = Path()
                    arc.move(to: CGPoint(x: -p.w * 0.75, y: 2))
                    arc.addQuadCurve(to: CGPoint(x: p.w * 0.75, y: 2), control: CGPoint(x: 0, y: -p.h * 0.62))
                    local.stroke(arc, with: .color(ink), style: StrokeStyle(lineWidth: pose.arcWidth, lineCap: .round))
                }
            }
        }
    }

    /// Body and eye colours. Every face is solid: the themed Hermes face is the theme text
    /// colour with eyes in the window colour, at full opacity, with no gradient or sheen.
    static func colors(_ palette: BotMarkPalette, text: Color, window: Color) -> (body: Color, eye: Color) {
        palette.themed ? (text, window) : (color(palette.body), color(palette.eye))
    }

    private static func color(_ rgb: UInt32) -> Color {
        Color(red: Double(rgb >> 16 & 255) / 255, green: Double(rgb >> 8 & 255) / 255, blue: Double(rgb & 255) / 255)
    }
}

// MARK: - Bot Chat

/// An empty Bot Chat: the bot's face, its name and role, and what to do (desktop's
/// `chat-empty.tsx`). `ChatView` shows it in place of its own empty state.
struct BotChatEmptyView: View {
    @Environment(HermesAppModel.self) private var model
    let bot: RosterBot

    var body: some View {
        VStack(spacing: 10) {
            BotAvatar(bot: bot, size: 64)
            Text(model.botDisplayName(bot))
                .font(AppFont.ui(.title3, .semibold))
            if let role = BotRowLabel.roleText(for: bot) {
                Text(role)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }
            Text(BotRules.chatEmptyText)
                .font(AppFont.callout)
                .foregroundStyle(.secondary)
        }
        .padding(.horizontal, 24)
        .frame(maxWidth: .infinity, minHeight: 240)
        // Centred in the chat, not pressed against the message box.
        .containerRelativeFrame(.vertical) { height, _ in height * 0.8 }
    }
}
