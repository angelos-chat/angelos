import Foundation
import HermesCore
import Observation

// Kanban K1–K2, read and act on the board: mirrors Android's `Kanban.kt` for
// iOS/iPadOS. Pure types, rules, action state, and per-scene navigation live here so the model
// builds and tests on Linux.

enum KanbanAvailability: Equatable, Sendable {
    case unknown, available, missing, noRest
}

/// Board-level notice shown above the column list (dismissible).
enum KanbanBoardNotice: Equatable, Sendable {
    case warning(String)
    case dispatched(KanbanDispatchOutcome)
    case error(String)
}

/// Task-level inline status notice after a write.
enum KanbanTaskNotice: Equatable, Sendable {
    case specified(newTitle: String?)
    case decomposed(childCount: Int, newTitle: String?)
    case warning(String)
    case savedRefreshFailed(String)
}

/// Actions that can be in flight on a single task detail.
enum KanbanTaskAction: Equatable, Sendable {
    case comment, unblock, approve, requestChanges, replyAndResume, stopWorker, reassign, specify, decompose, delete
}

/// Status-derived action availability for a loaded task detail (D2, D3, D5, D10).
struct KanbanTaskActionSet: Equatable, Sendable {
    var primary: KanbanTaskAction? = nil
    var canReassign = true
    var reassignRequiresStopConfirm = false
    var canDecompose = false
    var canAddChild = true
    var canDelete = true
    var deleteBlockedByRunning = false
    var canRequestChanges = false
    var canReplyAndResume = false
}

/// Per-task inline action feedback and comment draft on a scene.
struct KanbanTaskViewState: Equatable, Sendable {
    var actionError: String? = nil
    var actionNotice: KanbanTaskNotice? = nil
    var actionTimedOut = false
    var needsReloadBeforeRetry = false
    var commentDraft = ""
    var confirmApprove = false
}

struct KanbanNeedKey: Hashable, Sendable {
    let gatewayId, board, taskId: String; let kind: KanbanNeedKind
    var notificationId: String { kanbanNotificationIdentifier(gatewayId: gatewayId, board: board, taskId: taskId) }
}
extension KanbanNeed {
    var key: KanbanNeedKey { KanbanNeedKey(gatewayId: gateway ?? "", board: board, taskId: taskId, kind: kind) }
    var route: KanbanTaskRoute { KanbanTaskRoute(gatewayId: gateway ?? "", board: board, taskId: taskId) }
    var notificationId: String { key.notificationId }
}
struct KanbanNeedsDiff: Equatable, Sendable {
    let notify: [KanbanNeed]; let withdraw: [String]
    static let none = KanbanNeedsDiff(notify: [], withdraw: [])
}
struct KanbanTaskRevealRequest: Identifiable, Equatable, Sendable {
    let id = UUID(); let route: KanbanTaskRoute; let window: String?; let sceneSessionId: String?
}

/// Pure in-memory needs-you state and dedupe tracker (D4, D6).
struct KanbanNeedsTracker: Sendable {
    private var baselined: Set<String> = []
    private var outstanding: [String: [KanbanNeed]] = [:]
    private var seen: [String: Set<KanbanNeedKey>] = [:]
    var items: [KanbanNeed] { outstanding.keys.sorted().flatMap { outstanding[$0] ?? [] } }
    func priorBoards(for gatewayId: String) -> [String] {
        Array(Set((seen[gatewayId] ?? []).map(\.board))).sorted()
    }
    mutating func reconcileGateway(_ gatewayId: String, scanned: [KanbanNeed], failedBoards: Set<String> = []) -> KanbanNeedsDiff {
        reconcile(gatewayId, scanned.filter { !failedBoards.contains($0.board) }, keepBoard: { failedBoards.contains($0) }, markBaselined: true)
    }
    mutating func reconcileBoard(_ gatewayId: String, board: String, boardNeeds: [KanbanNeed]) -> KanbanNeedsDiff {
        reconcile(gatewayId, boardNeeds, keepBoard: { $0 != board }, markBaselined: false)
    }
    private mutating func reconcile(_ gatewayId: String, _ incoming: [KanbanNeed], keepBoard: (String) -> Bool, markBaselined: Bool) -> KanbanNeedsDiff {
        let fresh = incoming.map { var c = $0; c.gateway = gatewayId; return c }
        let prevSeen = seen[gatewayId] ?? [], prevChecked = prevSeen.filter { !keepBoard($0.board) }, freshKeys = Set(fresh.map(\.key))
        let silent = markBaselined ? baselined.insert(gatewayId).inserted : !baselined.contains(gatewayId)
        outstanding[gatewayId] = (outstanding[gatewayId] ?? []).filter { keepBoard($0.board) } + fresh
        seen[gatewayId] = prevSeen.filter { keepBoard($0.board) }.union(freshKeys)
        guard !silent else { return .none }
        return KanbanNeedsDiff(notify: fresh.filter { !prevChecked.contains($0.key) },
                               withdraw: Array(Set(prevChecked.subtracting(freshKeys).map(\.notificationId))))
    }
    mutating func hideGateway(_ gatewayId: String) -> [String] {
        Array(Set((outstanding.removeValue(forKey: gatewayId) ?? []).map(\.notificationId)))
    }
    mutating func forgetGateway(_ gatewayId: String) -> [String] {
        baselined.remove(gatewayId)
        _ = outstanding.removeValue(forKey: gatewayId)
        return Array(Set((seen.removeValue(forKey: gatewayId) ?? []).map(\.notificationId)))
    }
    func allNotificationIds() -> [String] { Array(Set(seen.values.joined().map(\.notificationId))) }
}

/// Draft state for the New-task sheet. One `idempotencyKey` is generated on open and reused on retries.
struct KanbanNewTaskForm: Equatable, Identifiable, Sendable {
    let gatewayId: String
    /// Concrete board slug pinned when opened.
    let board: String?
    let idempotencyKey: String
    var title = ""
    var body = ""
    var assignee: String? = nil
    var tenant = ""
    var priority = 0
    var parentId: String? = nil
    var parentTitle: String? = nil
    var triage = false
    var assignees: [String] = []
    var tenants: [String] = []
    var parentCandidates: [KanbanLinkedTask] = []
    var submitting = false
    var error: String? = nil

    var id: String { idempotencyKey }
    var canSubmit: Bool { !submitting && KanbanRules.nonBlank(title) != nil }
}

/// One gateway's board state as the Kanban tab shows it.
struct KanbanGatewayState: Equatable, Sendable {
    var availability: KanbanAvailability = .unknown
    var boards: [KanbanBoardInfo] = []
    /// Board chosen in the switcher; `nil` follows the gateway's current board.
    var selectedBoard: String? = nil
    /// Concrete slug pinned when `board` loaded; carried into every write, form, and confirmation.
    var pinnedBoard: String? = nil
    var board: KanbanBoard? = nil
    /// Device clock (ms) when `board` arrived, anchoring running timers to the gateway's `now`.
    var boardReceivedAtMs: Int64 = 0
    var refreshing = false
    var nudging = false
    var notice: KanbanBoardNotice? = nil
    var error: String? = nil
    var column: String? = nil

    var shownColumn: String {
        if let column, KanbanRules.columns.contains(column) { return column }
        return KanbanRules.defaultColumn(for: board)
    }

    var chosenBoard: KanbanBoardInfo? {
        if let slug = selectedBoard ?? pinnedBoard, let match = boards.first(where: { $0.slug == slug }) { return match }
        return boards.first(where: \.current) ?? boards.first
    }

    /// Concrete slug of the displayed board for writes and task reads.
    var writeBoardSlug: String? {
        pinnedBoard ?? selectedBoard ?? boards.first(where: \.current)?.slug ?? boards.first?.slug
    }
}

/// One profile's cards in "In progress"; `assignee == nil` holds unassigned cards.
struct KanbanLane: Equatable, Identifiable, Sendable {
    let assignee: String?
    let cards: [KanbanCard]
    var id: String { assignee ?? "\u{0}unassigned" }
}

/// One task screen on a scene's navigation stack; `board` is the concrete pinned board slug.
struct KanbanTaskRoute: Hashable, Sendable {
    let gatewayId: String
    let board: String?
    let taskId: String
}

struct KanbanState: Equatable, Sendable {
    var gateways: [String: KanbanGatewayState] = [:]
    /// Outstanding "needs you" items across all connected, unpaused gateways (D4, D7).
    var needs: [KanbanNeed] = []
    /// Per-task in-flight writes keyed by route so the guard survives Back → reopen and multi-window scenes.
    var inFlightActions: [KanbanTaskRoute: KanbanTaskAction] = [:]
    /// Retained New-task drafts keyed by gateway so draft + idempotency key survive disconnect/tab teardown.
    var newTaskForms: [String: KanbanNewTaskForm] = [:]
}

/// Non-observed bookkeeping for probes, generation fencing, visible-only 5 s polling, and 30 s needs-you scans.
final class KanbanTasks {
    var probeTasks: [String: Task<Void, Never>] = [:]
    var poller: Task<Void, Never>?
    /// Visible board panes keyed by scene/pane id → gateway id currently visible for polling.
    var visiblePanes: [String: String] = [:]
    /// Open Kanban task currently visible on screen per pane/window id (for notification suppression).
    var visibleTasks: [String: KanbanTaskRoute] = [:]
    var needsTracker = KanbanNeedsTracker()
    var needsLoops: [String: Task<Void, Never>] = [:]
    var activeNeedsScans: [String: Task<Void, Never>] = [:]
    var openTaskJob: Task<Void, Never>?
    var probeGenerations: [String: UInt64] = [:]
    var boardGenerations: [String: UInt64] = [:]
    var boardSwitchGenerations: [String: UInt64] = [:]
    var needsGenerations: [String: UInt64] = [:]
    var pollInterval: Duration = KanbanRules.refreshInterval
    var needsInterval: Duration = KanbanRules.needsInterval
    var tapWaitTimeout: Duration = KanbanRules.tapWaitTimeout
    var clockMs: () -> Int64 = { Int64(Date().timeIntervalSince1970 * 1000) }
    var newIdempotencyKey: () -> String = { UUID().uuidString }

    func bump(_ map: inout [String: UInt64], for gatewayId: String) -> UInt64 {
        let next = (map[gatewayId] ?? 0) &+ 1
        map[gatewayId] = next
        return next
    }
}

/// Per-scene Kanban navigation, task action, and New-task form state: each iPad window owns its own
/// gateway pick under "All Gateways", its own task Back stack, and its own New-task sheet.
@MainActor
@Observable
final class KanbanSceneState {
    var pickedGatewayId: String? = nil
    private(set) var taskStack: [KanbanTaskRoute] = []
    private(set) var taskDetails: [KanbanTaskRoute: LoadState<KanbanTaskDetail>] = [:]
    private(set) var taskViewStates: [KanbanTaskRoute: KanbanTaskViewState] = [:]
    private(set) var newTaskGatewayId: String? = nil
    private var newTaskKey: String? = nil
    @ObservationIgnored private weak var formModel: HermesAppModel?
    @ObservationIgnored private var lastResolvedGatewayId: String? = nil
    @ObservationIgnored private var loadTask: Task<Void, Never>?
    @ObservationIgnored private var generation: UInt64 = 0

    var newTaskForm: KanbanNewTaskForm? {
        guard let gw = newTaskGatewayId, let form = formModel?.kanban.newTaskForms[gw], form.idempotencyKey == newTaskKey else { return nil }
        return form
    }
    var currentRoute: KanbanTaskRoute? { taskStack.last }
    var canGoBack: Bool { taskStack.count > 1 }
    func detail(for route: KanbanTaskRoute) -> LoadState<KanbanTaskDetail> { taskDetails[route] ?? .loading }
    func viewState(for route: KanbanTaskRoute) -> KanbanTaskViewState { taskViewStates[route] ?? KanbanTaskViewState() }
    func pendingAction(for route: KanbanTaskRoute, in model: HermesAppModel) -> KanbanTaskAction? { model.kanban.inFlightActions[route] }

    func pickGateway(_ gatewayId: String?, using model: HermesAppModel? = nil) {
        guard pickedGatewayId != gatewayId else { return }
        pickedGatewayId = gatewayId
        if let open = taskStack.first?.gatewayId, open != gatewayId { dismissTasks() }
        if let gw = newTaskGatewayId, gw != gatewayId, newTaskForm?.submitting != true {
            newTaskGatewayId = nil; newTaskKey = nil
        }
        if let model { formModel = model }
        if newTaskForm == nil, let gatewayId, let retained = formModel?.kanban.newTaskForms[gatewayId] {
            newTaskGatewayId = gatewayId; newTaskKey = retained.idempotencyKey
        }
    }

    @discardableResult
    func openTask(gatewayId: String, board: String? = nil, taskId: String, pinnedTap: Bool = false, using model: HermesAppModel) -> Task<Void, Never>? {
        guard model.isKanbanLive(gatewayId), model.hasRestAccess(gatewayId) else { return nil }
        let gw = model.kanbanState(for: gatewayId)
        let slug = KanbanRules.nonBlank(board)?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() ?? gw.writeBoardSlug
        let route = KanbanTaskRoute(gatewayId: gatewayId, board: slug, taskId: taskId)
        taskStack = [route]
        taskDetails = [route: .loading]
        taskViewStates = [route: KanbanTaskViewState()]
        model.withdrawKanbanNotification(route)
        return startTaskLoad(for: route, pinnedTap: pinnedTap, using: model)
    }

    @discardableResult
    func openPinnedTask(_ route: KanbanTaskRoute, using model: HermesAppModel) -> Task<Void, Never>? {
        pickedGatewayId = route.gatewayId
        return openTask(gatewayId: route.gatewayId, board: route.board, taskId: route.taskId, pinnedTap: true, using: model)
    }

    @discardableResult
    func openLinkedTask(_ taskId: String, using model: HermesAppModel) -> Task<Void, Never>? {
        guard let current = currentRoute, current.taskId != taskId,
              model.isKanbanLive(current.gatewayId), model.hasRestAccess(current.gatewayId)
        else { return nil }
        let next = KanbanTaskRoute(gatewayId: current.gatewayId, board: current.board, taskId: taskId)
        taskStack.append(next)
        taskDetails[next] = .loading
        taskViewStates[next] = KanbanTaskViewState()
        return startTaskLoad(for: next, using: model)
    }

    @discardableResult
    func popTask(using model: HermesAppModel) -> Task<Void, Never>? {
        guard !taskStack.isEmpty else { return nil }
        if taskStack.count <= 1 { dismissTasks(); return nil }
        let removed = taskStack.removeLast()
        if !taskStack.contains(removed) {
            taskDetails[removed] = nil
            taskViewStates[removed] = nil
        }
        return refreshTop(using: model)
    }

    func syncTaskStack(_ next: [KanbanTaskRoute], using model: HermesAppModel) {
        guard next != taskStack else { return }
        if next.isEmpty { dismissTasks(); return }
        let previousTop = taskStack.last
        taskStack = next
        let retained = Set(next)
        taskDetails = taskDetails.filter { retained.contains($0.key) }
        taskViewStates = taskViewStates.filter { retained.contains($0.key) }
        if next.last != previousTop { _ = refreshTop(using: model) }
    }

    @discardableResult
    func reloadCurrentTask(using model: HermesAppModel) -> Task<Void, Never>? {
        guard let top = currentRoute,
              pendingAction(for: top, in: model) == nil,
              model.isKanbanLive(top.gatewayId), model.hasRestAccess(top.gatewayId)
        else { return nil }
        if taskDetails[top]?.value == nil { taskDetails[top] = .loading }
        return startTaskLoad(for: top, using: model)
    }

    func setCommentDraft(_ text: String, for route: KanbanTaskRoute) {
        guard taskStack.contains(route) else { return }
        taskViewStates[route, default: KanbanTaskViewState()].commentDraft = text
    }

    func dismissTasks() {
        loadTask?.cancel()
        loadTask = nil
        generation &+= 1
        if !taskStack.isEmpty { taskStack.removeAll() }
        if !taskDetails.isEmpty { taskDetails.removeAll() }
        if !taskViewStates.isEmpty { taskViewStates.removeAll() }
    }

    @discardableResult
    func reconcile(availableIds: [String], activeId: String?, showsAll: Bool, using model: HermesAppModel? = nil) -> String? {
        if let picked = pickedGatewayId, !availableIds.contains(picked) { pickedGatewayId = nil }
        let resolved = KanbanRules.resolvedGatewayId(picked: pickedGatewayId, available: availableIds, activeId: activeId, showsAll: showsAll)
        let previousResolved = lastResolvedGatewayId
        lastResolvedGatewayId = resolved
        if let open = taskStack.first, resolved == nil || open.gatewayId != resolved {
            dismissTasks()
        }
        if let model {
            formModel = model
            if let form = newTaskForm {
                if !form.submitting, resolved == nil || form.gatewayId != resolved {
                    newTaskGatewayId = nil; newTaskKey = nil
                }
            } else {
                newTaskGatewayId = nil; newTaskKey = nil
            }
            if newTaskForm == nil, let resolved, resolved != previousResolved, let retained = model.kanban.newTaskForms[resolved] {
                newTaskGatewayId = resolved; newTaskKey = retained.idempotencyKey
            }
        }
        return resolved
    }

    // MARK: - New-task form

    func openNewTask(gatewayId: String, parent: KanbanLinkedTask? = nil, using model: HermesAppModel) {
        guard model.isKanbanLive(gatewayId), model.hasRestAccess(gatewayId) else { return }
        formModel = model
        if let existing = model.kanban.newTaskForms[gatewayId], existing.submitting || (parent == nil && existing.error != nil) {
            newTaskGatewayId = gatewayId; newTaskKey = existing.idempotencyKey
            return
        }
        let gw = model.kanbanState(for: gatewayId)
        let pinned: String?
        if parent != nil, let open = currentRoute, open.gatewayId == gatewayId {
            pinned = open.board ?? gw.writeBoardSlug
        } else {
            pinned = gw.writeBoardSlug
        }
        let board = gw.board
        let candidates = (board?.columns ?? []).flatMap(\.cards).map {
            KanbanLinkedTask(id: $0.id, title: KanbanRules.displayTitle($0.title, fallback: $0.id), status: $0.status)
        }
        let form = KanbanNewTaskForm(
            gatewayId: gatewayId,
            board: pinned,
            idempotencyKey: model.kanbanTasks.newIdempotencyKey(),
            parentId: parent?.id,
            parentTitle: parent.map { KanbanRules.linkedTitle($0) },
            triage: parent == nil && gw.shownColumn == "triage",
            assignees: board?.assignees ?? [],
            tenants: board?.tenants ?? [],
            parentCandidates: candidates
        )
        model.kanban.newTaskForms[gatewayId] = form
        newTaskGatewayId = gatewayId; newTaskKey = form.idempotencyKey
    }

    func updateNewTask(_ change: (inout KanbanNewTaskForm) -> Void) {
        guard var form = newTaskForm, let model = formModel, !form.submitting else { return }
        change(&form)
        form.error = nil
        model.kanban.newTaskForms[form.gatewayId] = form
    }

    func dismissNewTask() {
        if let form = newTaskForm {
            guard !form.submitting else { return }
            formModel?.kanban.newTaskForms[form.gatewayId] = nil
        }
        newTaskGatewayId = nil; newTaskKey = nil
    }

    @discardableResult
    func submitNewTask(using model: HermesAppModel) -> Task<Void, Never> {
        formModel = model
        guard let form = newTaskForm, form.canSubmit,
              model.isKanbanLive(form.gatewayId), model.hasRestAccess(form.gatewayId)
        else { return Task {} }
        model.kanban.newTaskForms[form.gatewayId]?.submitting = true
        model.kanban.newTaskForms[form.gatewayId]?.error = nil
        let key = form.idempotencyKey
        let request = KanbanRules.createTaskRequest(from: form)
        return Task { @MainActor [weak self, weak model] in
            guard let model else { return }
            var settled = false
            defer {
                if !settled, model.kanban.newTaskForms[form.gatewayId]?.idempotencyKey == key {
                    model.kanban.newTaskForms[form.gatewayId]?.submitting = false
                }
            }
            guard model.isKanbanLive(form.gatewayId), model.hasRestAccess(form.gatewayId) else { return }
            let created: KanbanCreatedTask
            do {
                created = try await model.client.kanbanCreateTask(gatewayId: form.gatewayId, board: form.board, task: request)
            } catch is CancellationError {
                return
            } catch {
                settled = true
                if model.kanban.newTaskForms[form.gatewayId]?.idempotencyKey == key {
                    model.kanban.newTaskForms[form.gatewayId]?.submitting = false
                    model.kanban.newTaskForms[form.gatewayId]?.error = error.hermesMessage
                }
                return
            }
            settled = true
            if model.kanban.newTaskForms[form.gatewayId]?.idempotencyKey == key { model.kanban.newTaskForms[form.gatewayId] = nil }
            if let self, self.newTaskKey == key { self.newTaskGatewayId = nil; self.newTaskKey = nil }
            let warning = KanbanRules.nonBlank(created.warning)
            if let warning, !model.isGatewayPaused(form.gatewayId) {
                model.setKanbanBoardNotice(gatewayId: form.gatewayId, notice: .warning(warning))
            }
            guard model.isKanbanLive(form.gatewayId) else { return }
            if let self, let parentId = form.parentId, let open = self.currentRoute,
               open.gatewayId == form.gatewayId, open.board == form.board, open.taskId == parentId {
                await self.reloadCurrentTask(using: model)?.value
                if let warning, self.currentRoute == open {
                    self.taskViewStates[open, default: KanbanTaskViewState()].actionNotice = .warning(warning)
                }
            }
            await model.refreshKanbanBoard(gatewayId: form.gatewayId)
        }
    }

    // MARK: - Task writes

    @discardableResult
    func addComment(using model: HermesAppModel) -> Task<Void, Never> {
        guard let route = currentRoute else { return Task {} }
        let text = viewState(for: route).commentDraft
        guard KanbanRules.nonBlank(text) != nil else { return Task {} }
        return runTaskWrite(.comment, using: model) { route, model in
            try await model.client.kanbanAddComment(gatewayId: route.gatewayId, taskId: route.taskId, board: route.board, body: text)
            return .reload(nil)
        }
    }

    @discardableResult
    func unblockTask(using model: HermesAppModel) -> Task<Void, Never> {
        runTaskWrite(.unblock, using: model) { route, model in
            try await model.client.kanbanUnblockTask(gatewayId: route.gatewayId, taskId: route.taskId, board: route.board)
            return .reload(nil)
        }
    }

    /// Re-read before Approve confirm and refuse if no longer in review (D3, M1).
    @discardableResult
    func requestApproveConfirmation(using model: HermesAppModel) -> Task<Void, Never> {
        runTaskWrite(.approve, using: model) { r, m in .approveChecked(try await m.client.kanbanTask(gatewayId: r.gatewayId, taskId: r.taskId, board: r.board)) }
    }
    func dismissApproveConfirmation(for route: KanbanTaskRoute) { taskViewStates[route]?.confirmApprove = false }
    @discardableResult
    func confirmApproveTask(using model: HermesAppModel) -> Task<Void, Never> {
        if let route = currentRoute { taskViewStates[route]?.confirmApprove = false }
        return runTaskWrite(.approve, using: model) { r, m in try await m.client.kanbanApproveTask(gatewayId: r.gatewayId, taskId: r.taskId, board: r.board); return .reload(nil) }
    }
    @discardableResult
    func replyAndResume(using model: HermesAppModel) -> Task<Void, Never> {
        runReplyTransition(.replyAndResume, using: model) { r, m, t in try await m.client.kanbanReplyAndResume(gatewayId: r.gatewayId, taskId: r.taskId, board: r.board, body: t) }
    }
    @discardableResult
    func requestChanges(using model: HermesAppModel) -> Task<Void, Never> {
        runReplyTransition(.requestChanges, using: model) { r, m, t in try await m.client.kanbanRequestChanges(gatewayId: r.gatewayId, taskId: r.taskId, board: r.board, body: t) }
    }
    private func runReplyTransition(_ action: KanbanTaskAction, using model: HermesAppModel, call: @escaping @MainActor (KanbanTaskRoute, HermesAppModel, String) async throws -> KanbanReplyOutcome) -> Task<Void, Never> {
        guard let route = currentRoute, let text = KanbanRules.nonBlank(viewState(for: route).commentDraft) else { return Task {} }
        return runTaskWrite(action, using: model) { r, m in
            let out = try await call(r, m, text)
            return .reload(nil, error: out.resumed ? nil : out.message, clearDraft: out.commentPosted)
        }
    }

    @discardableResult
    func reassignTask(assignee: String?, reclaimFirst: Bool, using model: HermesAppModel) -> Task<Void, Never> {
        runTaskWrite(.reassign, using: model) { route, model in
            try await model.client.kanbanReassignTask(gatewayId: route.gatewayId, taskId: route.taskId, board: route.board,
                                                      assignee: assignee, reclaimFirst: reclaimFirst)
            return .reload(nil)
        }
    }

    @discardableResult
    func reclaimTask(using model: HermesAppModel) -> Task<Void, Never> {
        runTaskWrite(.stopWorker, using: model) { route, model in
            try await model.client.kanbanReclaimTask(gatewayId: route.gatewayId, taskId: route.taskId, board: route.board)
            return .reload(nil)
        }
    }

    @discardableResult
    func specifyTask(using model: HermesAppModel) -> Task<Void, Never> {
        runTaskWrite(.specify, using: model) { route, model in
            let out = try await model.client.kanbanSpecifyTask(gatewayId: route.gatewayId, taskId: route.taskId, board: route.board)
            return out.ok ? .reload(.specified(newTitle: out.newTitle)) : .refused(out.reason ?? "")
        }
    }

    @discardableResult
    func decomposeTask(using model: HermesAppModel) -> Task<Void, Never> {
        runTaskWrite(.decompose, using: model) { route, model in
            let out = try await model.client.kanbanDecomposeTask(gatewayId: route.gatewayId, taskId: route.taskId, board: route.board)
            return out.ok ? .reload(.decomposed(childCount: out.childIds.count, newTitle: out.newTitle)) : .refused(out.reason ?? "")
        }
    }

    @discardableResult
    func deleteTask(using model: HermesAppModel) -> Task<Void, Never> {
        guard let route = currentRoute, detail(for: route).value?.task.status != KanbanRules.inProgress else { return Task {} }
        return runTaskWrite(.delete, using: model) { route, model in
            try await model.client.kanbanDeleteTask(gatewayId: route.gatewayId, taskId: route.taskId, board: route.board)
            return .deleted
        }
    }

    private enum TaskWriteResult {
        case reload(KanbanTaskNotice?, error: String? = nil, clearDraft: Bool = false)
        case refused(String)
        case approveChecked(KanbanTaskDetail)
        case deleted
    }

    private static func isTimeout(_ error: Error) -> Bool {
        if case HermesError.Timeout = error { return true }
        return false
    }

    private static func isConflict(_ error: Error) -> Bool {
        if case HermesError.Rpc(code: 409, _) = error { return true }
        return false
    }

    private func applyRefreshedDetail(_ fresh: KanbanTaskDetail, for route: KanbanTaskRoute) {
        guard currentRoute == route else { return }
        loadTask?.cancel(); loadTask = nil; generation &+= 1; taskDetails[route] = .loaded(fresh)
    }

    private static func refreshBoardAfterWrite(_ route: KanbanTaskRoute, using model: HermesAppModel) async {
        guard model.isKanbanLive(route.gatewayId) else { return }
        await model.refreshKanbanBoard(gatewayId: route.gatewayId)
        if route.board != model.kanbanState(for: route.gatewayId).writeBoardSlug { _ = model.triggerKanbanNeedsScan(gatewayId: route.gatewayId) }
    }

    private func runTaskWrite(
        _ action: KanbanTaskAction,
        using model: HermesAppModel,
        operation: @escaping @MainActor (KanbanTaskRoute, HermesAppModel) async throws -> TaskWriteResult
    ) -> Task<Void, Never> {
        guard let route = currentRoute else { return Task {} }
        let currentView = viewState(for: route)
        let retryBlocked = currentView.needsReloadBeforeRetry && (action == .specify || action == .decompose)
        guard model.kanban.inFlightActions[route] == nil,
              !retryBlocked,
              model.isKanbanLive(route.gatewayId),
              model.hasRestAccess(route.gatewayId)
        else { return Task {} }

        model.kanban.inFlightActions[route] = action
        var cleared = currentView
        cleared.actionError = nil
        cleared.actionNotice = nil
        cleared.actionTimedOut = false
        taskViewStates[route] = cleared

        return Task { @MainActor [weak self, weak model] in
            guard let model else { return }
            var released = false
            @MainActor func release() {
                if !released {
                    released = true
                    model.kanban.inFlightActions.removeValue(forKey: route)
                }
            }
            defer { release() }
            guard model.isKanbanLive(route.gatewayId), model.hasRestAccess(route.gatewayId) else { return }

            let result: TaskWriteResult
            do {
                result = try await operation(route, model)
            } catch is CancellationError {
                return
            } catch where Self.isTimeout(error) {
                if action == .specify || action == .decompose {
                    // Refresh before offering retry: the server's aux call may have finished.
                    let reloaded: Result<KanbanTaskDetail, Error> = if model.isKanbanLive(route.gatewayId) {
                        await model.fetchKanbanTaskDetail(route: route)
                    } else {
                        .failure(error)
                    }
                    release()
                    if let self, self.currentRoute == route {
                        var state = self.viewState(for: route)
                        switch reloaded {
                        case .success(let fresh):
                            self.applyRefreshedDetail(fresh, for: route)
                            state.actionTimedOut = true
                            state.needsReloadBeforeRetry = false
                            state.actionError = nil
                        case .failure(let refreshError):
                            state.actionTimedOut = false
                            state.needsReloadBeforeRetry = true
                            state.actionError = refreshError.hermesMessage
                        }
                        self.taskViewStates[route] = state
                    }
                    if model.isKanbanLive(route.gatewayId) { await model.refreshKanbanBoard(gatewayId: route.gatewayId) }
                    return
                }
                release()
                if let self, self.currentRoute == route {
                    self.taskViewStates[route, default: KanbanTaskViewState()].actionError = error.hermesMessage
                }
                return
            } catch {
                let conflict = Self.isConflict(error)
                var refreshed: KanbanTaskDetail? = nil
                if conflict, model.isKanbanLive(route.gatewayId),
                   case .success(let fresh) = await model.fetchKanbanTaskDetail(route: route) {
                    refreshed = fresh
                }
                release()
                if let self, self.currentRoute == route {
                    if let refreshed { self.applyRefreshedDetail(refreshed, for: route) }
                    self.taskViewStates[route, default: KanbanTaskViewState()].actionError = error.hermesMessage
                }
                if conflict, model.isKanbanLive(route.gatewayId) { await model.refreshKanbanBoard(gatewayId: route.gatewayId) }
                return
            }

            switch result {
            case .refused(let reason):
                release()
                if let self, self.currentRoute == route {
                    self.taskViewStates[route, default: KanbanTaskViewState()].actionError = reason
                }
            case .approveChecked(let fresh):
                let stillReview = fresh.task.status == "review"
                release()
                if let self, self.currentRoute == route {
                    self.applyRefreshedDetail(fresh, for: route)
                    var state = self.viewState(for: route)
                    state.confirmApprove = stillReview
                    state.actionError = stillReview ? nil : "This task is now \(fresh.task.status) and can no longer be approved."
                    self.taskViewStates[route] = state
                }
                if !stillReview { await Self.refreshBoardAfterWrite(route, using: model) }
            case .deleted:
                release()
                if let self, self.taskStack.contains(route) {
                    let previousTop = self.currentRoute
                    let remaining = KanbanRules.pruneDeletedTaskStack(self.taskStack, deleting: route)
                    self.loadTask?.cancel()
                    self.loadTask = nil
                    self.generation &+= 1
                    if remaining.isEmpty {
                        self.dismissTasks()
                    } else {
                        self.taskStack = remaining
                        let retained = Set(remaining)
                        self.taskDetails = self.taskDetails.filter { retained.contains($0.key) }
                        self.taskViewStates = self.taskViewStates.filter { retained.contains($0.key) }
                        if let top = remaining.last {
                            if top != previousTop {
                                self.taskDetails[top] = .loading
                                self.taskViewStates[top] = KanbanTaskViewState()
                            } else if self.taskDetails[top]?.value == nil {
                                self.taskDetails[top] = .loading
                            }
                            if model.isKanbanLive(route.gatewayId) { await self.startTaskLoad(for: top, using: model).value }
                        }
                    }
                }
                await Self.refreshBoardAfterWrite(route, using: model)
            case .reload(let notice, let outcomeError, let clearDraft):
                let shouldClearDraft = action == .comment || clearDraft
                if let self, self.taskStack.contains(route), shouldClearDraft || outcomeError != nil {
                    var state = self.viewState(for: route)
                    if shouldClearDraft { state.commentDraft = "" }
                    if outcomeError != nil { state.actionError = outcomeError }
                    self.taskViewStates[route] = state
                }
                let reloaded: Result<KanbanTaskDetail, Error>? = if model.isKanbanLive(route.gatewayId) {
                    await model.fetchKanbanTaskDetail(route: route)
                } else {
                    nil
                }
                release()
                if let self, self.taskStack.contains(route) {
                    var state = self.viewState(for: route)
                    switch reloaded {
                    case .success(let fresh):
                        if self.currentRoute == route { self.applyRefreshedDetail(fresh, for: route) }
                        else { self.taskDetails[route] = .loaded(fresh) }
                        state.actionNotice = notice
                        state.needsReloadBeforeRetry = false
                    case .failure(let refreshError):
                        state.actionNotice = .savedRefreshFailed(refreshError.hermesMessage)
                    case nil:
                        state.actionNotice = notice
                    }
                    state.actionError = outcomeError
                    state.actionTimedOut = false
                    self.taskViewStates[route] = state
                }
                await Self.refreshBoardAfterWrite(route, using: model)
            }
        }
    }

    private func refreshTop(using model: HermesAppModel) -> Task<Void, Never>? {
        guard let top = currentRoute else { dismissTasks(); return nil }
        if taskDetails[top] == nil || taskDetails[top]?.error != nil { taskDetails[top] = .loading }
        return startTaskLoad(for: top, using: model)
    }

    private func startTaskLoad(for route: KanbanTaskRoute, pinnedTap: Bool = false, using model: HermesAppModel) -> Task<Void, Never> {
        loadTask?.cancel()
        generation &+= 1
        let (gen, expectedStack, lifecycle) = (generation, taskStack, model.lifecycleGeneration)
        let task = Task { [weak self, weak model] in
            guard let self, let model, model.isKanbanLive(route.gatewayId), model.hasRestAccess(route.gatewayId) else { return }
            let result = await model.fetchKanbanTaskDetail(route: route)
            guard !Task.isCancelled, self.generation == gen, self.taskStack == expectedStack,
                  model.isLifecycleActive(lifecycle), model.isKanbanLive(route.gatewayId), model.gateway(route.gatewayId) != nil
            else { return }
            switch result {
            case .success(let detail):
                self.taskDetails[route] = .loaded(detail)
                if var state = self.taskViewStates[route], state.needsReloadBeforeRetry {
                    state.needsReloadBeforeRetry = false; state.actionError = nil; self.taskViewStates[route] = state
                }
                if pinnedTap {
                    model.selectKanbanColumn(gatewayId: route.gatewayId, key: detail.task.status)
                    if model.kanbanState(for: route.gatewayId).board == nil {
                        await model.refreshKanbanBoard(gatewayId: route.gatewayId, allowNotFoundFallback: false)
                    }
                }
            case .failure(is CancellationError): return
            case .failure(let error):
                if pinnedTap, case HermesError.Rpc(code: 404, _) = error {
                    _ = model.triggerKanbanNeedsScan(gatewayId: route.gatewayId)
                    self.taskDetails[route] = .failed(KanbanRules.taskUnavailableMessage)
                } else { self.taskDetails[route] = .failed(error.hermesMessage) }
            }
        }
        loadTask = task
        return task
    }
}

/// Pure rules for Kanban K1–K2, mirroring Android's `Kanban.kt`.
enum KanbanRules {
    static let columns: [String] = ["triage", "todo", "scheduled", "ready", "running", "blocked", "review", "done"]
    static let emptyColumns: [KanbanColumn] = columns.map { KanbanColumn(key: $0, cards: []) }
    static let inProgress = "running"
    static let refreshInterval: Duration = .seconds(5)
    static let needsInterval: Duration = .seconds(30)
    static let tapWaitTimeout: Duration = .seconds(10)
    static let taskUnavailableMessage = "This task is no longer available."

    static func nonBlank(_ text: String?) -> String? {
        guard let text, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        return text
    }

    static func taskActions(for status: String) -> KanbanTaskActionSet {
        switch status {
        case "triage":
            KanbanTaskActionSet(primary: .specify, canDecompose: true)
        case "blocked":
            KanbanTaskActionSet(primary: .unblock, canReplyAndResume: true)
        case "scheduled":
            KanbanTaskActionSet(primary: .unblock)
        case "review":
            KanbanTaskActionSet(primary: .approve, canRequestChanges: true)
        case inProgress:
            KanbanTaskActionSet(primary: .stopWorker, reassignRequiresStopConfirm: true, canDelete: false, deleteBlockedByRunning: true)
        case "done", "archived":
            KanbanTaskActionSet(canReassign: false)
        default:
            KanbanTaskActionSet()
        }
    }

    static func needDetailLine(_ need: KanbanNeed) -> String {
        [need.kind == .input ? "Needs input" : "Waiting for review", nonBlank(need.reason)].compactMap { $0 }.joined(separator: " · ")
    }
    static func shouldClaimTaskReveal(_ r: KanbanTaskRevealRequest, window: String, sceneSessionId: String?, activeWindow: String?) -> Bool {
        if let w = r.window { return w == window }
        if let s = r.sceneSessionId { return sceneSessionId == s }
        return activeWindow == nil || activeWindow == window
    }

    static func pruneDeletedTaskStack<T: Equatable>(_ stack: [T], deleting item: T) -> [T] {
        var result: [T] = []
        for element in stack where element != item {
            if result.last != element { result.append(element) }
        }
        return result
    }

    static func canSendComment(draft: String, pendingAction: KanbanTaskAction?) -> Bool {
        pendingAction == nil && nonBlank(draft) != nil
    }

    static func reassignOptions(boardAssignees: [String], current: String?) -> [String] {
        Array(Set(boardAssignees + (nonBlank(current).map { [$0] } ?? []))).sorted()
    }

    static func createTaskRequest(from form: KanbanNewTaskForm) -> KanbanCreateTask {
        let trimmed = { (s: String?) -> String? in
            guard let t = s?.trimmingCharacters(in: .whitespacesAndNewlines), !t.isEmpty else { return nil }
            return t
        }
        return KanbanCreateTask(
            title: form.title.trimmingCharacters(in: .whitespacesAndNewlines),
            body: nonBlank(form.body),
            assignee: trimmed(form.assignee),
            tenant: trimmed(form.tenant),
            priority: Int64(form.priority),
            parent: trimmed(form.parentId),
            triage: form.triage,
            idempotencyKey: form.idempotencyKey
        )
    }

    static func dispatchNoticeText(_ outcome: KanbanDispatchOutcome) -> String {
        if outcome.skippedLocked { return "Dispatcher is already running." }
        if outcome.spawned > 0 {
            return "Started \(outcome.spawned) \(outcome.spawned == 1 ? "worker" : "workers")."
        }
        return "Nothing ready to start."
    }

    static func taskNoticeText(_ notice: KanbanTaskNotice) -> String {
        switch notice {
        case .specified:
            "Task specified."
        case .decomposed(let count, _):
            count > 0 ? "Created \(count) \(count == 1 ? "subtask" : "subtasks")." : "Refined in place."
        case .warning(let message):
            message
        case .savedRefreshFailed(let reason):
            "Saved, but could not refresh: \(reason)"
        }
    }

    static func taskBannerErrorText(_ state: KanbanTaskViewState) -> String? {
        if state.actionTimedOut {
            return "Request timed out. The task was refreshed so you can check before retrying."
        }
        if state.needsReloadBeforeRetry {
            let reason = nonBlank(state.actionError) ?? "The gateway could not complete that action."
            return "Request timed out, and the task could not be refreshed (\(reason)). Reload the task before retrying."
        }
        if let error = state.actionError {
            return nonBlank(error) ?? "The gateway could not complete that action."
        }
        return nil
    }

    static func statusLabel(_ status: String) -> String {
        switch status {
        case "triage": "Triage"
        case "todo": "Todo"
        case "scheduled": "Scheduled"
        case "ready": "Ready"
        case "running": "In progress"
        case "blocked": "Blocked"
        case "review": "Review"
        case "done": "Done"
        default: status
        }
    }

    static func tabShown(availability: KanbanAvailability?, connected: Bool, paused: Bool) -> Bool {
        connected && !paused && availability == .available
    }

    static func shouldReturnToChats(selectedIsKanban: Bool, kanbanShown: Bool) -> Bool {
        selectedIsKanban && !kanbanShown
    }

    static func resolvedGatewayId(picked: String?, available: [String], activeId: String?, showsAll: Bool) -> String? {
        if showsAll, let picked, available.contains(picked) { return picked }
        if let activeId, available.contains(activeId) { return activeId }
        return available.first
    }

    static func polledGatewayId(paneVisible: Bool, resolvedGatewayId: String?, sideBySide: Bool, hasOpenTask: Bool) -> String? {
        guard paneVisible, let resolvedGatewayId, sideBySide || !hasOpenTask else { return nil }
        return resolvedGatewayId
    }

    static func boardSlugToSelect(_ info: KanbanBoardInfo) -> String? { info.current ? nil : info.slug }

    static func defaultColumn(for board: KanbanBoard?) -> String {
        let cols = board?.columns ?? []
        if cols.contains(where: { $0.key == inProgress && !$0.cards.isEmpty }) { return inProgress }
        return cols.first(where: { !$0.cards.isEmpty && columns.contains($0.key) })?.key ?? columns[0]
    }

    static func lanes(cards: [KanbanCard], assignees: [String]) -> [KanbanLane] {
        var byAssignee: [String?: [KanbanCard]] = [:]
        for card in cards { byAssignee[nonBlank(card.assignee), default: []].append(card) }
        var seen: Set<String> = []
        let known = assignees.filter { byAssignee[$0] != nil && seen.insert($0).inserted }
        let others = byAssignee.keys.compactMap { $0 }.filter { !seen.contains($0) }.sorted()
        var result = (known + others).map { KanbanLane(assignee: $0, cards: byAssignee[$0]!) }
        if let unassigned = byAssignee[nil] { result.append(KanbanLane(assignee: nil, cards: unassigned)) }
        return result
    }

    static func runSeconds(card: KanbanCard, board: KanbanBoard, receivedAtMs: Int64, nowMs: Int64) -> Int64? {
        guard card.status == inProgress, let start = card.currentRunStartedAt ?? card.startedAt else { return nil }
        let gatewayNow = board.now.map { $0 + (nowMs - receivedAtMs) / 1_000 } ?? (nowMs / 1_000)
        return max(0, gatewayNow - start)
    }

    static func openRunSeconds(run: KanbanRun, nowMs: Int64) -> Int64? {
        guard run.endedAt == nil, run.startedAt > 0 else { return nil }
        return max(0, nowMs / 1_000 - run.startedAt)
    }

    static func formatDuration(_ seconds: Int64) -> String {
        let s = max(0, seconds)
        let (h, m, sec) = (s / 3_600, (s % 3_600) / 60, s % 60)
        let (mm, ss) = (m < 10 ? "0\(m)" : "\(m)", sec < 10 ? "0\(sec)" : "\(sec)")
        return h > 0 ? "\(h):\(mm):\(ss)" : "\(m):\(ss)"
    }

    static func formatFileSize(_ bytes: UInt64) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(clamping: bytes), countStyle: .file)
    }

    static func displayTitle(_ title: String, fallback id: String) -> String { nonBlank(title) ?? id }
    static func linkedTitle(_ linked: KanbanLinkedTask) -> String { nonBlank(linked.title) ?? linked.id }

    static func runOutcomeLabel(_ run: KanbanRun) -> String {
        if let outcome = nonBlank(run.outcome) { return outcome }
        if run.endedAt != nil, let status = nonBlank(run.status) { return status }
        return "Running"
    }

    static func relativeTime(epochSeconds: Int64, nowMs: Int64) -> String? {
        guard epochSeconds > 0 else { return nil }
        return RelativeTime.string(
            for: Date(timeIntervalSince1970: Double(epochSeconds)),
            now: Date(timeIntervalSince1970: Double(nowMs) / 1_000)
        )
    }
}
