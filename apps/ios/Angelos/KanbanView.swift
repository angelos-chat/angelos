import HermesCore
import SwiftUI

/// Kanban K1–K2 tab: compact iPhone column chips + card list + `NavigationStack`;
/// regular iPad `HStack + Divider` list-detail split (as in `CapabilitiesView`). Gateway pick under
/// "All Gateways", task Back stack, and the New-task sheet are per scene (`@State`).
struct KanbanView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.horizontalSizeClass) private var sizeClass
    @Environment(\.modalWindowId) private var window
    @Binding var pendingTask: KanbanTaskRevealRequest?
    @State private var scene = KanbanSceneState()
    @State private var fallbackPaneId = UUID().uuidString
    @State private var paneVisible = false

    private var paneId: String { window.isEmpty ? fallbackPaneId : window }
    private var sideBySide: Bool { sizeClass == .regular }
    private var availableGateways: [GatewayConfig] { model.kanbanAvailableGateways }
    private var availableIds: [String] { availableGateways.map(\.id) }
    private var visibleTaskRoute: KanbanTaskRoute? { paneVisible ? scene.currentRoute : nil }

    private var resolvedGatewayId: String? {
        KanbanRules.resolvedGatewayId(picked: scene.pickedGatewayId, available: availableIds,
                                      activeId: model.activeGateway?.id, showsAll: model.sidebarShowsAllGateways)
    }

    private var polledGatewayId: String? {
        KanbanRules.polledGatewayId(paneVisible: paneVisible, resolvedGatewayId: resolvedGatewayId,
                                    sideBySide: sideBySide, hasOpenTask: !scene.taskStack.isEmpty)
    }

    private var compactPath: Binding<[KanbanTaskRoute]> {
        Binding(get: { sideBySide ? [] : scene.taskStack },
                set: { if !sideBySide { scene.syncTaskStack($0, using: model) } })
    }

    private var newTaskBinding: Binding<KanbanNewTaskForm?> {
        Binding(get: { scene.newTaskForm },
                set: { if $0 == nil, model.isKanbanTabShown { scene.dismissNewTask() } })
    }

    private struct ReconcileKey: Equatable {
        let ids: [String]; let active: String?; let all: Bool
    }

    private var reconcileKey: ReconcileKey {
        ReconcileKey(ids: availableIds, active: model.activeGateway?.id, all: model.sidebarShowsAllGateways)
    }

    var body: some View {
        NavigationStack(path: compactPath) {
            content
                .navigationTitle("Kanban")
                .navigationBarTitleDisplayMode(.inline)
                .gatewaySwitch()
                .toolbar {
                    ToolbarItemGroup(placement: .primaryAction) {
                        if let gw = resolvedGatewayId {
                            let state = model.kanbanState(for: gw)
                            if model.isKanbanLive(gw), model.hasRestAccess(gw) {
                                Button("New task", systemImage: "plus") {
                                    scene.openNewTask(gatewayId: gw, using: model)
                                }
                                .disabled(state.board == nil)
                                Menu {
                                    Button(state.nudging ? "Nudging dispatcher…" : "Nudge dispatcher", systemImage: "bolt") {
                                        Task { await model.nudgeKanbanDispatcher(gatewayId: gw) }
                                    }
                                    .disabled(state.nudging)
                                    Button("Refresh", systemImage: "arrow.clockwise") {
                                        Task { await model.refreshKanbanBoard(gatewayId: gw, manual: true) }
                                    }
                                    .disabled(state.refreshing)
                                } label: {
                                    Label("Board actions", systemImage: "ellipsis.circle")
                                }
                            } else {
                                Button("Refresh", systemImage: "arrow.clockwise") {
                                    Task { await model.refreshKanbanBoard(gatewayId: gw, manual: true) }
                                }
                                .disabled(state.refreshing)
                            }
                        }
                    }
                }
                .navigationDestination(for: KanbanTaskRoute.self) { route in
                    KanbanTaskDetailView(route: route, scene: scene, showInlineHeader: false)
                        .navigationTitle(detailTitle(for: route))
                        .navigationBarTitleDisplayMode(.inline)
                }
        }
        .sheet(item: newTaskBinding) { _ in KanbanNewTaskView(scene: scene) }
        .onChange(of: reconcileKey, initial: true) { _, _ in _ = reconcile() }
        .onChange(of: pendingTask, initial: true) { _, request in
            guard let request else { return }
            pendingTask = nil
            _ = scene.openPinnedTask(request.route, using: model)
        }
        .onAppear {
            paneVisible = true
            let target = KanbanRules.polledGatewayId(paneVisible: true, resolvedGatewayId: reconcile(),
                                                     sideBySide: sideBySide, hasOpenTask: !scene.taskStack.isEmpty)
            model.setKanbanPaneVisible(paneId: paneId, gatewayId: target)
        }
        .onDisappear { paneVisible = false; model.setKanbanPaneVisible(paneId: paneId, gatewayId: nil) }
        .onChange(of: polledGatewayId) { _, target in model.setKanbanPaneVisible(paneId: paneId, gatewayId: target) }
        .onChange(of: visibleTaskRoute, initial: true) { _, route in model.setKanbanVisibleTask(paneId: paneId, route: route) }
    }

    @ViewBuilder
    private var content: some View {
        if let gw = resolvedGatewayId {
            if sideBySide {
                HStack(spacing: 0) {
                    boardPane(for: gw, selectedTaskId: scene.currentRoute?.taskId).frame(maxWidth: .infinity)
                    Divider()
                    detailPane.frame(minWidth: 320, maxWidth: 440)
                }
            } else {
                boardPane(for: gw, selectedTaskId: nil)
            }
        } else if !model.kanban.needs.isEmpty {
            List {
                Section("Needs you (\(model.kanban.needs.count))") {
                    ForEach(model.kanban.needs, id: \.key) { KanbanNeedRow(need: $0) }
                }
            }.listStyle(.insetGrouped)
        } else {
            ContentUnavailableView("Kanban Unavailable", systemImage: "rectangle.split.3x1",
                                   description: Text("Connect a gateway with the Kanban plugin enabled to view its board."))
        }
    }

    private func boardPane(for gatewayId: String, selectedTaskId: String?) -> some View {
        KanbanBoardPane(gatewayId: gatewayId, availableGateways: availableGateways, selectedTaskId: selectedTaskId,
                        onPickGateway: { scene.pickGateway($0, using: model) },
                        onSelectBoard: { slug in scene.dismissTasks(); Task { await model.selectKanbanBoard(gatewayId: gatewayId, slug: slug) } }) { card in
            _ = scene.openTask(gatewayId: gatewayId, board: model.kanbanState(for: gatewayId).writeBoardSlug,
                               taskId: card.id, using: model)
        }
    }

    @ViewBuilder
    private var detailPane: some View {
        if let route = scene.currentRoute {
            KanbanTaskDetailView(route: route, scene: scene, showInlineHeader: true)
                .id(route)
        } else {
            ContentUnavailableView("No Task Selected", systemImage: "sidebar.right",
                                   description: Text("Choose a card from the board to inspect its details."))
        }
    }

    private func detailTitle(for route: KanbanTaskRoute) -> String {
        scene.detail(for: route).value.map { KanbanRules.displayTitle($0.task.title, fallback: $0.task.id) } ?? route.taskId
    }

    @discardableResult
    private func reconcile() -> String? {
        scene.reconcile(availableIds: availableIds, activeId: model.activeGateway?.id,
                        showsAll: model.sidebarShowsAllGateways, using: model)
    }
}

/// Compact row for a Kanban task needing the user, reused in Kanban and Chats (D7).
struct KanbanNeedRow: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.modalWindowId) private var window
    let need: KanbanNeed

    var body: some View {
        Button { model.launchOpenKanbanTask(need.route, inWindow: window) } label: {
            VStack(alignment: .leading, spacing: 2) {
                Text(KanbanRules.displayTitle(need.title, fallback: need.taskId))
                    .font(AppFont.body).foregroundStyle(AppTheme.text).lineLimit(1)
                Text(KanbanRules.needDetailLine(need))
                    .font(AppFont.footnote).foregroundStyle(AppTheme.muted).lineLimit(1)
                if let place = kanbanNotificationText(need: need, gatewayName: model.kanbanGatewayName(for: need.gateway ?? "")).subtitle {
                    Text(place).font(AppFont.caption).foregroundStyle(AppTheme.muted).lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 4).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

private struct KanbanBoardPane: View {
    @Environment(HermesAppModel.self) private var model
    let gatewayId: String
    let availableGateways: [GatewayConfig]
    let selectedTaskId: String?
    let onPickGateway: (String) -> Void
    let onSelectBoard: (String?) -> Void
    let onOpenCard: (KanbanCard) -> Void

    var body: some View {
        let state = model.kanbanState(for: gatewayId)
        let columns = (state.board?.columns.isEmpty == false) ? state.board!.columns : KanbanRules.emptyColumns
        let shown = state.shownColumn
        let needs = model.kanban.needs
        VStack(spacing: 0) {
            if !needs.isEmpty {
                needsStrip(needs)
                Divider()
            }
            if model.sidebarShowsAllGateways || state.boards.count > 1 { controlsBar(state: state); Divider() }
            columnChips(columns: columns, shown: shown)
            Divider()
            if state.board != nil, let error = state.error {
                HStack(spacing: 8) {
                    Text("Could not refresh: \(error)").font(AppFont.caption).foregroundStyle(AppTheme.danger)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Button("Retry") { Task { await model.refreshKanbanBoard(gatewayId: gatewayId, manual: true) } }
                        .font(AppFont.ui(.caption, .semibold))
                }
                .padding(.horizontal, 16).padding(.vertical, 8)
                Divider()
            }
            if let notice = state.notice {
                boardNoticeBanner(notice)
            }
            boardBody(state: state, columns: columns, shown: shown)
        }
    }

    @ViewBuilder
    private func needsStrip(_ needs: [KanbanNeed]) -> some View {
        let rows = VStack(spacing: 6) {
            ForEach(needs, id: \.key) {
                KanbanNeedRow(need: $0)
                    .padding(.horizontal, 12).background(AppTheme.surfaceAlt, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            }
        }.padding(.horizontal, 16).padding(.bottom, 8)
        VStack(alignment: .leading, spacing: 0) {
            Text("Needs you (\(needs.count))").font(AppFont.footnote).foregroundStyle(AppTheme.muted).padding(.horizontal, 16).padding(.vertical, 6)
            if needs.count > 2 { ScrollView { rows }.frame(maxHeight: 168) } else { rows }
        }
    }

    @ViewBuilder
    private func boardNoticeBanner(_ notice: KanbanBoardNotice) -> some View {
        let text: String = switch notice {
        case .warning(let message): message
        case .error(let message): message
        case .dispatched(let outcome): KanbanRules.dispatchNoticeText(outcome)
        }
        let foreground: Color = switch notice {
        case .error: AppTheme.danger
        case .warning: AppTheme.warning
        case .dispatched: AppTheme.text
        }
        HStack(spacing: 8) {
            Text(text).font(AppFont.caption).foregroundStyle(foreground)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button("Dismiss", systemImage: "xmark") { model.dismissKanbanBoardNotice(gatewayId: gatewayId) }
                .labelStyle(.iconOnly)
                .font(AppFont.caption)
                .foregroundStyle(AppTheme.muted)
        }
        .padding(.horizontal, 16).padding(.vertical, 8)
        .background(AppTheme.surfaceAlt)
        Divider()
    }

    private func controlsBar(state: KanbanGatewayState) -> some View {
        HStack(spacing: 12) {
            if model.sidebarShowsAllGateways {
                if availableGateways.count > 1 {
                    Menu {
                        ForEach(availableGateways) { gw in
                            Button { onPickGateway(gw.id) } label: { pickerItem(gw.name, selected: gw.id == gatewayId) }
                        }
                    } label: {
                        menuLabel(availableGateways.first(where: { $0.id == gatewayId })?.name ?? gatewayId, icon: "server.rack")
                    }
                } else if let only = availableGateways.first {
                    Label(only.name, systemImage: "server.rack").font(AppFont.subheadline).foregroundStyle(.secondary).lineLimit(1)
                }
            }
            if state.boards.count > 1 {
                let chosen = state.chosenBoard
                Menu {
                    ForEach(state.boards) { info in
                        Button {
                            if info.slug != chosen?.slug { onSelectBoard(KanbanRules.boardSlugToSelect(info)) }
                        } label: { pickerItem(info.name, selected: info.slug == chosen?.slug) }
                    }
                } label: { menuLabel("Board: \(chosen?.name ?? state.selectedBoard ?? "Current")", icon: nil) }
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 16).padding(.vertical, 8)
    }

    @ViewBuilder
    private func pickerItem(_ title: String, selected: Bool) -> some View {
        if selected { Label(title, systemImage: "checkmark") } else { Text(title) }
    }

    private func menuLabel(_ text: String, icon: String?) -> some View {
        HStack(spacing: 4) {
            if let icon { Image(systemName: icon).font(AppFont.caption) }
            Text(text).lineLimit(1)
            Image(systemName: "chevron.down").font(AppFont.symbol(.caption2, .semibold))
        }.font(AppFont.ui(.subheadline, .medium))
    }

    private func columnChips(columns: [KanbanColumn], shown: String) -> some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(columns) { column in
                    let selected = column.key == shown
                    let label = KanbanRules.statusLabel(column.key)
                    Button { model.selectKanbanColumn(gatewayId: gatewayId, key: column.key) } label: {
                        Text("\(label) \(column.cards.count)")
                            .font(AppFont.ui(.subheadline, selected ? .semibold : .regular)).lineLimit(1)
                            .padding(.horizontal, 12).padding(.vertical, 6)
                            .background(selected ? AppTheme.accent : AppTheme.surfaceAlt, in: Capsule())
                            .foregroundStyle(selected ? Color.white : AppTheme.text)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("\(label), \(column.cards.count) cards")
                    .accessibilityAddTraits(selected ? .isSelected : [])
                }
            }
            .padding(.horizontal, 16).padding(.vertical, 8)
        }
    }

    @ViewBuilder
    private func boardBody(state: KanbanGatewayState, columns: [KanbanColumn], shown: String) -> some View {
        if state.board == nil, let error = state.error {
            ContentUnavailableView {
                Label("Board Could Not Be Read", systemImage: "exclamationmark.triangle")
            } description: { Text(error) } actions: {
                Button("Retry") { Task { await model.refreshKanbanBoard(gatewayId: gatewayId, manual: true) } }.buttonStyle(.bordered)
            }
        } else if let board = state.board {
            let column = columns.first(where: { $0.key == shown }) ?? KanbanColumn(key: shown, cards: [])
            let nowMs = model.kanbanNowMs()
            List {
                if column.cards.isEmpty {
                    Text("No cards here.").font(AppFont.body).foregroundStyle(.secondary)
                } else if column.key == KanbanRules.inProgress {
                    ForEach(KanbanRules.lanes(cards: column.cards, assignees: board.assignees)) { lane in
                        Section {
                            ForEach(lane.cards) { card in
                                cardRow(card, runSeconds: KanbanRules.runSeconds(card: card, board: board,
                                                                                 receivedAtMs: state.boardReceivedAtMs, nowMs: nowMs))
                            }
                        } header: { Text("\(lane.assignee ?? "Unassigned") \(lane.cards.count)").font(AppFont.footnote) }
                    }
                } else {
                    ForEach(column.cards) { card in cardRow(card, runSeconds: nil) }
                }
            }
            .listStyle(.insetGrouped)
            .refreshable { await model.refreshKanbanBoard(gatewayId: gatewayId, manual: true) }
        } else {
            ProgressView("Reading the board…").frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func cardRow(_ card: KanbanCard, runSeconds: Int64?) -> some View {
        Button { onOpenCard(card) } label: {
            VStack(alignment: .leading, spacing: 6) {
                Text(KanbanRules.displayTitle(card.title, fallback: card.id))
                    .font(AppFont.ui(.subheadline, .semibold)).foregroundStyle(AppTheme.text).lineLimit(2)
                FlowLayout(spacing: 8) {
                    if let assignee = KanbanRules.nonBlank(card.assignee) { metaChip(assignee) }
                    if card.priority != 0 { metaChip("P\(card.priority)").accessibilityLabel("Priority \(card.priority)") }
                    if let p = card.progress { metaChip("\(p.done)/\(p.total)").accessibilityLabel("Subtasks done: \(p.done) of \(p.total)") }
                    if card.commentCount > 0 {
                        Label("\(card.commentCount)", systemImage: "bubble.right").font(AppFont.caption)
                            .foregroundStyle(AppTheme.muted).accessibilityLabel("Comments: \(card.commentCount)")
                    }
                    if card.warningCount > 0 {
                        Label("\(card.warningCount)", systemImage: "exclamationmark.triangle.fill").font(AppFont.caption)
                            .foregroundStyle(AppTheme.danger).accessibilityLabel("Warnings: \(card.warningCount)")
                    }
                    if let runSeconds {
                        let elapsed = KanbanRules.formatDuration(runSeconds)
                        Label(elapsed, systemImage: "timer").font(AppFont.caption.monospacedDigit())
                            .foregroundStyle(AppTheme.muted).accessibilityLabel("Running for \(elapsed)")
                    }
                }
                if let summary = KanbanRules.nonBlank(card.latestSummary) {
                    Text(summary).font(AppFont.caption).foregroundStyle(AppTheme.muted).lineLimit(2)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 2).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .listRowBackground(card.id == selectedTaskId ? Color.accentColor.opacity(0.12) : nil)
    }

    private func metaChip(_ text: String) -> some View {
        Text(text).font(AppFont.caption).foregroundStyle(AppTheme.muted).lineLimit(1)
    }
}
