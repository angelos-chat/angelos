import Foundation
import HermesCore

// Kanban K1–K2 controller on `HermesAppModel` (`core/src/kanban.rs`, mirroring Android `Kanban.kt`).
// Probes eligible gateways on connect/selection, polls visible boards every 5 s while active,
// pins concrete board slugs for reads and writes, fences stale replies, and guards pause/no-REST.

extension HermesAppModel {
    func isKanbanLive(_ gatewayId: String) -> Bool {
        !isShutDown && !isGatewayPaused(gatewayId) && isConnected(gatewayId)
    }

    func kanbanState(for gatewayId: String) -> KanbanGatewayState {
        kanban.gateways[gatewayId] ?? KanbanGatewayState()
    }

    func isKanbanShown(_ gatewayId: String) -> Bool {
        KanbanRules.tabShown(availability: kanban.gateways[gatewayId]?.availability,
                             connected: isConnected(gatewayId), paused: isGatewayPaused(gatewayId))
    }

    var kanbanAvailableGateways: [GatewayConfig] { listedGateways.filter { isKanbanShown($0.id) } }
    var isKanbanTabShown: Bool { !kanbanAvailableGateways.isEmpty || !kanban.needs.isEmpty }
    func kanbanGatewayName(for gatewayId: String) -> String? { gateways.count > 1 ? gateway(gatewayId)?.name : nil }
    func kanbanNowMs() -> Int64 { kanbanTasks.clockMs() }
    var isPollingKanban: Bool { kanbanTasks.poller != nil }

    func canScanKanbanNeeds(_ gatewayId: String) -> Bool {
        let a = kanbanState(for: gatewayId).availability
        return isKanbanLive(gatewayId) && hasRestAccess(gatewayId) && (a == .available || a == .unknown)
    }

    // MARK: - Discovery & reads

    @discardableResult
    func probeKanban(gatewayId: String) async -> Bool {
        guard isKanbanLive(gatewayId), requireKanbanRest(gatewayId) else { return false }
        let (lifecycle, gen) = (lifecycleGeneration, kanbanTasks.bump(&kanbanTasks.probeGenerations, for: gatewayId))
        do {
            let boards = try await client.kanbanBoards(gatewayId: gatewayId)
            guard !Task.isCancelled, isLifecycleActive(lifecycle), kanbanTasks.probeGenerations[gatewayId] == gen,
                  isKanbanLive(gatewayId), gateway(gatewayId) != nil
            else { return false }
            if let boards {
                updateKanban(gatewayId) { state in
                    state.availability = .available
                    state.boards = boards
                    state.error = nil
                    if let sel = state.selectedBoard, !boards.contains(where: { $0.slug == sel }) { state.selectedBoard = nil }
                }
                if kanbanTasks.visiblePanes.values.contains(gatewayId), kanbanTasks.poller == nil {
                    syncKanbanPoller(immediate: true)
                }
            } else {
                markKanbanMissing(gatewayId)
            }
            return true
        } catch is CancellationError {
            return false
        } catch {
            guard isLifecycleActive(lifecycle), kanbanTasks.probeGenerations[gatewayId] == gen,
                  isKanbanLive(gatewayId), gateway(gatewayId) != nil
            else { return false }
            updateKanban(gatewayId) { $0.error = error.hermesMessage }
            return false
        }
    }

    func refreshKanbanBoard(gatewayId: String, manual: Bool = false, allowNotFoundFallback: Bool = true) async {
        guard isKanbanLive(gatewayId), requireKanbanRest(gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        let needProbe = manual || kanbanState(for: gatewayId).selectedBoard == nil
        if manual {
            updateKanban(gatewayId) { $0.refreshing = true }
        } else if kanbanState(for: gatewayId).availability != .available {
            return
        }
        if needProbe {
            let ok = await probeKanban(gatewayId: gatewayId)
            guard ok, !Task.isCancelled, isLifecycleActive(lifecycle), isKanbanLive(gatewayId) else {
                if manual, gateway(gatewayId) != nil { updateKanban(gatewayId) { $0.refreshing = false } }
                return
            }
        }
        let current = kanbanState(for: gatewayId)
        guard current.availability == .available else {
            updateKanban(gatewayId) { $0.refreshing = false }; return
        }
        let selected = current.selectedBoard
        let slug = selected ?? current.boards.first(where: \.current)?.slug ?? current.boards.first?.slug
        let gen = kanbanTasks.bump(&kanbanTasks.boardGenerations, for: gatewayId)
        let outcome: Result<KanbanBoard?, Error>
        do {
            outcome = .success(try await client.kanbanBoard(gatewayId: gatewayId, board: slug, tenant: nil))
        } catch is CancellationError {
            if gateway(gatewayId) != nil { updateKanban(gatewayId) { $0.refreshing = false } }
            return
        } catch {
            outcome = .failure(error)
        }
        guard !Task.isCancelled, isLifecycleActive(lifecycle), isKanbanLive(gatewayId), gateway(gatewayId) != nil,
              kanbanTasks.boardGenerations[gatewayId] == gen, kanbanState(for: gatewayId).selectedBoard == selected
        else {
            if gateway(gatewayId) != nil, kanbanTasks.boardGenerations[gatewayId] == gen {
                updateKanban(gatewayId) { $0.refreshing = false }
            }
            return
        }

        switch outcome {
        case .success(nil):
            markKanbanMissing(gatewayId)
        case .success(let board?):
            updateKanban(gatewayId) {
                $0.board = board
                $0.pinnedBoard = slug
                $0.boardReceivedAtMs = kanbanTasks.clockMs()
                $0.error = nil
                $0.refreshing = false
            }
            if let slug {
                let boardName = current.boards.first(where: { $0.slug == slug })?.name ?? slug
                let diff = kanbanTasks.needsTracker.reconcileBoard(
                    gatewayId, board: slug, boardNeeds: needsYouFromBoard(boardSlug: slug, boardName: boardName, board: board)
                )
                applyKanbanNeedsDiff(gatewayId: gatewayId, diff: diff)
            }
        case .failure(let error):
            if case HermesError.Rpc(code: 404, _) = error, selected != nil, allowNotFoundFallback {
                updateKanban(gatewayId) {
                    $0.selectedBoard = nil; $0.pinnedBoard = nil; $0.board = nil; $0.column = nil; $0.error = nil
                }
                await refreshKanbanBoard(gatewayId: gatewayId, manual: true, allowNotFoundFallback: false)
            } else {
                updateKanban(gatewayId) { $0.error = error.hermesMessage; $0.refreshing = false }
            }
        }
    }

    func selectKanbanBoard(gatewayId: String, slug: String?) async {
        guard !isShutDown else { return }
        let switchGen = kanbanTasks.bump(&kanbanTasks.boardSwitchGenerations, for: gatewayId)
        stopKanbanPoller()
        resetKanbanBoard(gatewayId, selected: slug, pinned: slug)
        await refreshKanbanBoard(gatewayId: gatewayId)
        guard !isShutDown, kanbanTasks.boardSwitchGenerations[gatewayId] == switchGen else { return }
        syncKanbanPoller(immediate: false)
    }

    private func resetKanbanBoard(_ gatewayId: String, selected: String?, pinned: String?) {
        _ = kanbanTasks.bump(&kanbanTasks.boardGenerations, for: gatewayId)
        updateKanban(gatewayId) { $0.selectedBoard = selected; $0.pinnedBoard = pinned; $0.board = nil; $0.error = nil; $0.notice = nil; $0.column = nil }
    }

    func selectKanbanColumn(gatewayId: String, key: String) { updateKanban(gatewayId) { $0.column = key } }

    func dismissKanbanBoardNotice(gatewayId: String) {
        guard kanban.gateways[gatewayId] != nil else { return }
        updateKanban(gatewayId) { $0.notice = nil }
    }

    func setKanbanBoardNotice(gatewayId: String, notice: KanbanBoardNotice?) {
        guard gateway(gatewayId) != nil else { return }
        updateKanban(gatewayId) { $0.notice = notice }
    }

    /// Board-level `POST /dispatch` nudge using the concrete pinned board slug.
    func nudgeKanbanDispatcher(gatewayId: String) async {
        guard isKanbanLive(gatewayId), hasRestAccess(gatewayId), !kanbanState(for: gatewayId).nudging else { return }
        let selectedBefore = kanbanState(for: gatewayId).selectedBoard
        let boardSlug = kanbanState(for: gatewayId).writeBoardSlug
        updateKanban(gatewayId) { $0.nudging = true; $0.notice = nil }
        var settled = false
        defer {
            if !settled, gateway(gatewayId) != nil { updateKanban(gatewayId) { $0.nudging = false } }
        }
        guard isKanbanLive(gatewayId), hasRestAccess(gatewayId) else { return }
        let result: Result<KanbanDispatchOutcome, Error>
        do {
            result = .success(try await client.kanbanDispatch(gatewayId: gatewayId, board: boardSlug))
        } catch is CancellationError {
            return
        } catch {
            result = .failure(error)
        }
        let notice: KanbanBoardNotice = switch result {
        case .success(let outcome): .dispatched(outcome)
        case .failure(let error): .error(error.hermesMessage)
        }
        settled = true
        if gateway(gatewayId) != nil {
            updateKanban(gatewayId) { state in
                let showNotice = !isGatewayPaused(gatewayId)
                    && state.selectedBoard == selectedBefore
                    && state.writeBoardSlug == boardSlug
                state.nudging = false
                if showNotice { state.notice = notice }
            }
        }
        if case .success = result, isKanbanLive(gatewayId) {
            await refreshKanbanBoard(gatewayId: gatewayId)
        }
    }

    func fetchKanbanTaskDetail(route: KanbanTaskRoute) async -> Result<KanbanTaskDetail, Error> {
        guard isKanbanLive(route.gatewayId), hasRestAccess(route.gatewayId) else {
            return .failure(HermesError.Connection(message: "Gateway is not connected."))
        }
        do {
            return .success(try await client.kanbanTask(gatewayId: route.gatewayId, taskId: route.taskId, board: route.board))
        } catch {
            return .failure(error)
        }
    }

    func loadKanbanTask(gatewayId: String, taskId: String, board: String?) async -> LoadState<KanbanTaskDetail>? {
        guard isKanbanLive(gatewayId), hasRestAccess(gatewayId) else { return nil }
        let lifecycle = lifecycleGeneration
        let result = await fetchKanbanTaskDetail(route: KanbanTaskRoute(gatewayId: gatewayId, board: board, taskId: taskId))
        guard !Task.isCancelled, isLifecycleActive(lifecycle), isKanbanLive(gatewayId), gateway(gatewayId) != nil else { return nil }
        switch result {
        case .success(let detail): return .loaded(detail)
        case .failure(is CancellationError): return nil
        case .failure(let error): return .failed(error.hermesMessage)
        }
    }

    // MARK: - Needs-you monitor & tap routing (K3: D4–D6, D8–D9)

    private func markKanbanMissing(_ gatewayId: String) {
        kanbanTasks.needsLoops.removeValue(forKey: gatewayId)?.cancel()
        kanban.gateways[gatewayId] = KanbanGatewayState(availability: .missing)
        hideKanbanNeeds(gatewayId: gatewayId)
        syncKanbanPoller(immediate: false)
    }

    func syncKanbanNeedsLoop(gatewayId: String, immediate: Bool = false) {
        kanbanTasks.needsLoops.removeValue(forKey: gatewayId)?.cancel()
        guard isAppActive, canScanKanbanNeeds(gatewayId) else { return }
        if immediate { _ = triggerKanbanNeedsScan(gatewayId: gatewayId) }
        let lifecycle = lifecycleGeneration
        kanbanTasks.needsLoops[gatewayId] = Task { [weak self] in
            while !Task.isCancelled {
                guard let self, self.isLifecycleActive(lifecycle), self.isAppActive else { return }
                try? await Task.sleep(for: self.kanbanTasks.needsInterval)
                guard !Task.isCancelled else { return }
                guard self.isLifecycleActive(lifecycle), self.isAppActive, self.canScanKanbanNeeds(gatewayId) else {
                    self.kanbanTasks.needsLoops[gatewayId] = nil; return
                }
                _ = self.triggerKanbanNeedsScan(gatewayId: gatewayId)
            }
        }
    }

    @discardableResult
    func triggerKanbanNeedsScan(gatewayId: String) -> Task<Void, Never> {
        guard canScanKanbanNeeds(gatewayId) else { return Task {} }
        if let active = kanbanTasks.activeNeedsScans[gatewayId] { return active }
        let (lifecycle, gen) = (lifecycleGeneration, kanbanTasks.needsGenerations[gatewayId] ?? 0)
        let task = Task { @MainActor [weak self] in
            guard let self else { return }
            defer { if (self.kanbanTasks.needsGenerations[gatewayId] ?? 0) == gen { self.kanbanTasks.activeNeedsScans[gatewayId] = nil } }
            guard self.isLifecycleActive(lifecycle), self.canScanKanbanNeeds(gatewayId) else { return }
            if self.kanbanState(for: gatewayId).availability == .unknown {
                let ok = await self.probeKanban(gatewayId: gatewayId)
                guard !Task.isCancelled, self.isLifecycleActive(lifecycle), (self.kanbanTasks.needsGenerations[gatewayId] ?? 0) == gen else { return }
                if !ok || self.kanbanState(for: gatewayId).availability != .available {
                    if !self.canScanKanbanNeeds(gatewayId) { self.kanbanTasks.needsLoops.removeValue(forKey: gatewayId)?.cancel() }
                    return
                }
            }
            let scan: KanbanNeedsScan?
            do { scan = try await self.client.kanbanNeedsYou(gatewayId: gatewayId, priorBoards: self.kanbanTasks.needsTracker.priorBoards(for: gatewayId)) }
            catch { return }
            guard !Task.isCancelled, self.isLifecycleActive(lifecycle), self.isKanbanLive(gatewayId), self.gateway(gatewayId) != nil,
                  (self.kanbanTasks.needsGenerations[gatewayId] ?? 0) == gen else { return }
            guard let scan else { self.markKanbanMissing(gatewayId); return }
            self.applyKanbanNeedsDiff(gatewayId: gatewayId, diff: self.kanbanTasks.needsTracker.reconcileGateway(gatewayId, scanned: scan.items, failedBoards: Set(scan.failedBoards)))
        }
        kanbanTasks.activeNeedsScans[gatewayId] = task
        return task
    }

    func applyKanbanNeedsDiff(gatewayId: String, diff: KanbanNeedsDiff) {
        kanban.needs = kanbanTasks.needsTracker.items
        notificationDeliverer.withdraw(identifiers: diff.withdraw)
        guard !diff.notify.isEmpty, isKanbanLive(gatewayId), notificationPreferences.enabled else { return }
        let (sound, gwName) = (notificationPreferences.soundEnabled, gateway(gatewayId)?.name)
        for need in diff.notify where !(isAppActive && isViewingKanbanTask(need.route)) {
            let text = kanbanNotificationText(need: need, gatewayName: gwName)
            notificationDeliverer.deliverKanban(KanbanNotificationPayload(
                identifier: need.notificationId, route: need.route,
                title: text.title, subtitle: text.subtitle, body: text.body, sound: sound
            ))
        }
    }

    func hideKanbanNeeds(gatewayId: String) {
        let ids = kanbanTasks.needsTracker.hideGateway(gatewayId); kanban.needs = kanbanTasks.needsTracker.items
        notificationDeliverer.withdraw(identifiers: ids)
    }
    func withdrawKanbanNotification(_ route: KanbanTaskRoute) {
        if let b = route.board, !b.isEmpty { notificationDeliverer.withdraw(identifiers: [kanbanNotificationIdentifier(gatewayId: route.gatewayId, board: b, taskId: route.taskId)]) }
    }
    func setKanbanVisibleTask(paneId: String, route: KanbanTaskRoute?) { kanbanTasks.visibleTasks[paneId] = route }
    func isViewingKanbanTask(_ route: KanbanTaskRoute) -> Bool { kanbanTasks.visibleTasks.values.contains(route) }
    func kanbanNoticePresentation(for route: KanbanTaskRoute) -> NoticePresentation {
        isGatewayPaused(route.gatewayId) || (isAppActive && isViewingKanbanTask(route)) ? .hidden : .banner
    }
    func unregisterKanbanWindow(_ window: String) {
        setKanbanPaneVisible(paneId: window, gatewayId: nil); kanbanTasks.visibleTasks[window] = nil
        if kanbanTaskToShow?.window == window { kanbanTaskToShow = nil }
    }
    func claimKanbanTaskToShow(window: String, sceneSessionId: String?) -> KanbanTaskRevealRequest? {
        guard let request = kanbanTaskToShow,
              KanbanRules.shouldClaimTaskReveal(request, window: window, sceneSessionId: sceneSessionId, activeWindow: activeModalWindowId)
        else { return nil }
        kanbanTaskToShow = nil
        if let state = windowModals[window], state.presentedScreenCover != nil
            || state.queue.contains(where: { if case .screenCover = $0.request { true } else { false } }) {
            beginScreenCoverDismissal(window: window, clearQueuedCover: true)
        }
        return request
    }

    @discardableResult
    func launchOpenKanbanTask(_ route: KanbanTaskRoute, inWindow window: String? = nil, sceneSessionId: String? = nil) -> Task<Void, Never> {
        kanbanTasks.openTaskJob?.cancel()
        let task = Task { @MainActor [weak self] in
            _ = await self?.openKanbanTask(gatewayId: route.gatewayId, board: route.board ?? "", taskId: route.taskId, inWindow: window, sceneSessionId: sceneSessionId)
        }
        kanbanTasks.openTaskJob = task
        return task
    }

    /// Route a notification, Chats-section, or Needs-you tap to an exact gateway/board/task (D9).
    /// Waits boundedly for connection and discovery on cold start/reconnect; never resumes a paused gateway.
    func openKanbanTask(gatewayId: String, board: String, taskId: String, inWindow window: String? = nil, sceneSessionId: String? = nil) async {
        guard !isShutDown else { return }
        func unavailable() { lastNotice = KanbanRules.taskUnavailableMessage }
        func rejected() -> Bool { gateway(gatewayId)?.paused != false }
        func failed() -> Bool { if case .failed = state(for: gatewayId) { true } else { false } }
        func p2pSleeping() -> Bool { gateway(gatewayId)?.isP2P == true && (p2pTasks.suspended || !p2pTasks.awake) }
        func live() -> Bool { !rejected() && isConnected(gatewayId) && !p2pSleeping() }
        if rejected() { unavailable(); return }
        if !live() {
            if !isNetworkOnline || failed() { unavailable(); return }
            await waitForKanban(timeout: kanbanTasks.tapWaitTimeout) { rejected() || !self.isNetworkOnline || live() || failed() }
        }
        guard !Task.isCancelled, !isShutDown else { return }
        guard live(), hasRestAccess(gatewayId) else { unavailable(); return }
        if kanbanState(for: gatewayId).availability == .unknown {
            if kanbanTasks.probeTasks[gatewayId] == nil { updateKanban(gatewayId) { $0.error = nil }; onKanbanGatewayConnected(gatewayId) }
            await waitForKanban(timeout: kanbanTasks.tapWaitTimeout) { !live() || self.kanbanState(for: gatewayId).availability != .unknown || self.kanbanState(for: gatewayId).error != nil }
        }
        guard !Task.isCancelled, !isShutDown else { return }
        guard live(), kanbanState(for: gatewayId).availability == .available else { unavailable(); return }
        let slug = board.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if !slug.isEmpty, !kanbanState(for: gatewayId).boards.contains(where: { $0.slug == slug }) {
            _ = await probeKanban(gatewayId: gatewayId)
            guard !Task.isCancelled, !isShutDown else { return }
            guard live(), kanbanState(for: gatewayId).boards.contains(where: { $0.slug == slug }) else { unavailable(); return }
        }
        if !slug.isEmpty, kanbanState(for: gatewayId).writeBoardSlug != slug {
            let nextSelected = kanbanState(for: gatewayId).boards.first { $0.slug == slug }.map(KanbanRules.boardSlugToSelect) ?? slug
            resetKanbanBoard(gatewayId, selected: nextSelected, pinned: slug)
        }
        if !preferences.sidebarShowsAllGateways && activeGateway?.id != gatewayId { selectGateway(id: gatewayId) }
        let route = KanbanTaskRoute(gatewayId: gatewayId, board: slug.isEmpty ? (kanbanState(for: gatewayId).writeBoardSlug ?? board) : slug, taskId: taskId)
        withdrawKanbanNotification(route)
        let resolvedWindow = window ?? (sceneSessionId == nil ? windowActivationOrder.last : nil)
        kanbanTaskToShow = KanbanTaskRevealRequest(route: route, window: resolvedWindow, sceneSessionId: sceneSessionId)
    }

    private func waitForKanban(timeout: Duration, until ready: @MainActor () -> Bool) async {
        let deadline = ContinuousClock.now + timeout
        while !ready(), !Task.isCancelled, !isShutDown, ContinuousClock.now < deadline { try? await Task.sleep(for: .milliseconds(20)) }
    }

    // MARK: - Visible-only 5 s polling & lifecycle

    func setKanbanPaneVisible(paneId: String, gatewayId: String?) {
        if gatewayId != nil, isShutDown { return }
        let before = Set(kanbanPollTargets())
        kanbanTasks.visiblePanes[paneId] = gatewayId
        let after = Set(kanbanPollTargets())
        if after.isEmpty {
            stopKanbanPoller()
        } else if !after.subtracting(before).isEmpty {
            syncKanbanPoller(restart: true, immediate: true)
        } else if kanbanTasks.poller == nil {
            syncKanbanPoller(immediate: true)
        }
    }

    func kanbanPollTargets() -> [String] {
        guard !isShutDown, isAppActive else { return [] }
        return Set(kanbanTasks.visiblePanes.values)
            .filter { isKanbanLive($0) && hasRestAccess($0) && kanbanState(for: $0).availability == .available }
            .sorted()
    }

    func onKanbanGatewayConnected(_ gatewayId: String) {
        kanbanTasks.probeTasks.removeValue(forKey: gatewayId)?.cancel()
        guard isKanbanLive(gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        kanbanTasks.probeTasks[gatewayId] = Task { [weak self] in
            guard let self, self.isLifecycleActive(lifecycle) else { return }
            defer { if !Task.isCancelled { self.kanbanTasks.probeTasks[gatewayId] = nil } }
            let probed = await self.probeKanban(gatewayId: gatewayId)
            guard !Task.isCancelled, self.isLifecycleActive(lifecycle) else { return }
            if self.canScanKanbanNeeds(gatewayId) { self.syncKanbanNeedsLoop(gatewayId: gatewayId, immediate: probed) }
        }
    }

    func onKanbanGatewaySelected(_ gatewayId: String) {
        if isKanbanLive(gatewayId), kanbanState(for: gatewayId).availability == .unknown { onKanbanGatewayConnected(gatewayId) }
    }

    func onKanbanScopeChanged() {
        for gw in listedGateways where isKanbanLive(gw.id) && kanbanState(for: gw.id).availability == .unknown {
            onKanbanGatewayConnected(gw.id)
        }
    }

    func onKanbanGatewayInactive(_ gatewayId: String) {
        kanbanTasks.probeTasks.removeValue(forKey: gatewayId)?.cancel()
        kanbanTasks.needsLoops.removeValue(forKey: gatewayId)?.cancel()
        kanbanTasks.activeNeedsScans.removeValue(forKey: gatewayId)?.cancel()
        _ = kanbanTasks.bump(&kanbanTasks.probeGenerations, for: gatewayId)
        _ = kanbanTasks.bump(&kanbanTasks.boardGenerations, for: gatewayId)
        _ = kanbanTasks.bump(&kanbanTasks.needsGenerations, for: gatewayId)
        hideKanbanNeeds(gatewayId: gatewayId)
        if kanban.gateways[gatewayId] != nil { updateKanban(gatewayId) { $0.refreshing = false } }
        if kanbanPollTargets().isEmpty { stopKanbanPoller() }
    }

    private func stopAllKanbanNeeds() {
        for id in kanbanTasks.activeNeedsScans.keys { _ = kanbanTasks.bump(&kanbanTasks.needsGenerations, for: id) }
        kanbanTasks.needsLoops.values.forEach { $0.cancel() }; kanbanTasks.needsLoops.removeAll()
        kanbanTasks.activeNeedsScans.values.forEach { $0.cancel() }; kanbanTasks.activeNeedsScans.removeAll()
    }

    func onKanbanAppActiveChanged(_ active: Bool) {
        if active {
            for r in kanbanTasks.visibleTasks.values { withdrawKanbanNotification(r) }
            syncKanbanPoller(immediate: true)
            for gw in gateways where canScanKanbanNeeds(gw.id) { syncKanbanNeedsLoop(gatewayId: gw.id, immediate: true) }
        } else {
            stopKanbanPoller()
            stopAllKanbanNeeds()
        }
    }

    func forgetKanban(gatewayId: String) {
        onKanbanGatewayInactive(gatewayId)
        notificationDeliverer.withdraw(identifiers: kanbanTasks.needsTracker.forgetGateway(gatewayId))
        kanban.gateways[gatewayId] = nil
        kanban.inFlightActions = kanban.inFlightActions.filter { $0.key.gatewayId != gatewayId }
        kanban.newTaskForms[gatewayId] = nil
        kanbanTasks.probeGenerations[gatewayId] = nil; kanbanTasks.boardGenerations[gatewayId] = nil
        kanbanTasks.boardSwitchGenerations[gatewayId] = nil; kanbanTasks.needsGenerations[gatewayId] = nil
        kanbanTasks.visiblePanes = kanbanTasks.visiblePanes.filter { $0.value != gatewayId }
        kanbanTasks.visibleTasks = kanbanTasks.visibleTasks.filter { $0.value.gatewayId != gatewayId }
        if kanbanTaskToShow?.route.gatewayId == gatewayId { kanbanTaskToShow = nil }
        if kanbanPollTargets().isEmpty { stopKanbanPoller() }
    }

    func shutdownKanban() {
        stopKanbanPoller(); stopAllKanbanNeeds()
        kanbanTasks.probeTasks.values.forEach { $0.cancel() }; kanbanTasks.probeTasks.removeAll()
        kanbanTasks.openTaskJob?.cancel(); kanbanTasks.openTaskJob = nil
        kanbanTasks.visiblePanes.removeAll(); kanbanTasks.visibleTasks.removeAll()
        kanbanTasks.boardSwitchGenerations.removeAll(); kanban.inFlightActions.removeAll(); kanban.newTaskForms.removeAll()
        kanbanTaskToShow = nil
        notificationDeliverer.withdraw(identifiers: kanbanTasks.needsTracker.allNotificationIds())
        for id in Set(kanbanTasks.probeGenerations.keys).union(kanbanTasks.boardGenerations.keys).union(kanbanTasks.needsGenerations.keys) {
            _ = kanbanTasks.bump(&kanbanTasks.probeGenerations, for: id)
            _ = kanbanTasks.bump(&kanbanTasks.boardGenerations, for: id)
            _ = kanbanTasks.bump(&kanbanTasks.needsGenerations, for: id)
        }
    }

    private func requireKanbanRest(_ gatewayId: String) -> Bool {
        guard hasRestAccess(gatewayId) else {
            kanbanTasks.needsLoops.removeValue(forKey: gatewayId)?.cancel()
            updateKanban(gatewayId) { $0.availability = .noRest; $0.refreshing = false }
            hideKanbanNeeds(gatewayId: gatewayId)
            syncKanbanPoller(immediate: false)
            return false
        }
        return true
    }

    private func stopKanbanPoller() {
        kanbanTasks.poller?.cancel()
        kanbanTasks.poller = nil
    }

    func syncKanbanPoller(restart: Bool = false, immediate: Bool) {
        if restart { stopKanbanPoller() }
        guard !kanbanPollTargets().isEmpty else { stopKanbanPoller(); return }
        guard kanbanTasks.poller == nil else { return }
        let lifecycle = lifecycleGeneration
        kanbanTasks.poller = Task { [weak self] in
            var first = immediate
            while !Task.isCancelled {
                guard let self, self.isLifecycleActive(lifecycle), self.isAppActive else { return }
                if !first {
                    try? await Task.sleep(for: self.kanbanTasks.pollInterval)
                    guard !Task.isCancelled, self.isLifecycleActive(lifecycle), self.isAppActive else { return }
                }
                first = false
                let targets = self.kanbanPollTargets()
                guard !targets.isEmpty else { self.kanbanTasks.poller = nil; return }
                for gatewayId in targets {
                    guard !Task.isCancelled, self.isLifecycleActive(lifecycle), self.isAppActive else { return }
                    await self.refreshKanbanBoard(gatewayId: gatewayId)
                }
            }
        }
    }

    private func updateKanban(_ gatewayId: String, _ change: (inout KanbanGatewayState) -> Void) {
        var state = kanban.gateways[gatewayId] ?? KanbanGatewayState()
        change(&state)
        kanban.gateways[gatewayId] = state
    }
}
