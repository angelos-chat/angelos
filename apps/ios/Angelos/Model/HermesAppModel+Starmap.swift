import Foundation
import HermesCore
import Observation

// MARK: - Learning Star Map (`apps/desktop/src/app/starmap/`, `apps/desktop/src/store/starmap.ts`, `web_routers/status.py:764-815`)

enum StarmapKindFilter: String, CaseIterable, Identifiable, Sendable {
    case all
    case skill
    case memory

    var id: String { rawValue }

    var label: String {
        switch self {
        case .all: "All"
        case .skill: "Skills"
        case .memory: "Memory"
        }
    }
}

enum StarmapConfirmAction: Identifiable, Equatable, Sendable {
    case saveEdit(id: String, label: String, content: String)
    case deleteNode(id: String, label: String, kind: String)

    var id: String {
        switch self {
        case .saveEdit(let id, _, _): "edit:\(id)"
        case .deleteNode(let id, _, _): "delete:\(id)"
        }
    }

    var title: String {
        switch self {
        case .saveEdit(_, let label, _): "Save changes to \"\(label)\"?"
        case .deleteNode(_, let label, let kind):
            kind == "skill" ? "Archive skill \"\(label)\"?" : "Delete memory \"\(label)\"?"
        }
    }

    var message: String {
        switch self {
        case .saveEdit:
            "This rewrites the node's markdown or memory entry on the gateway."
        case .deleteNode(_, _, let kind):
            kind == "skill"
                ? "The skill will be archived (and can be restored later via Curator)."
                : "This removes the memory chunk from the gateway's memory files."
        }
    }

    var confirmLabel: String {
        switch self {
        case .saveEdit: "Save Changes"
        case .deleteNode(_, _, let kind): kind == "skill" ? "Archive Skill" : "Delete Memory"
        }
    }

    var isDestructive: Bool {
        if case .deleteNode = self { return true }
        return false
    }
}

struct StarmapState {
    var shown = false
    var scope: ProfileScope?
    var graphLoad: LoadState<StarmapGraphOutcome>?
    var kindFilter: StarmapKindFilter = .all
    var categoryFilter: String?
    var searchQuery = ""
    var zoom: Double = 1.0
    var panX: Double = 0
    var panY: Double = 0
    var selectedNodeId: String?
    var detailLoad: LoadState<StarmapNodeDetailOutcome>?
    var draftContent = ""
    var editingContent = false
    var saving = false
    var confirmation: StarmapConfirmAction?
    var error: String?
    var notice: String?

    var filteredNodes: [StarmapNode] {
        guard let graph = graphLoad?.value else { return [] }
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return graph.nodes.filter { node in
            if kindFilter != .all && node.kind != kindFilter.rawValue {
                return false
            }
            if let cat = categoryFilter, !cat.isEmpty, node.category != cat {
                return false
            }
            if !q.isEmpty {
                let hay = "\(node.label) \(node.category) \(node.id) \(node.memorySource ?? "")".lowercased()
                if !hay.contains(q) { return false }
            }
            return true
        }
    }

    var filteredEdges: [StarmapEdge] {
        guard let graph = graphLoad?.value else { return [] }
        let visibleIds = Set(filteredNodes.map(\.id))
        return graph.edges.filter { visibleIds.contains($0.source) && visibleIds.contains($0.target) }
    }

    var selectedNode: StarmapNode? {
        guard let selectedNodeId, let graph = graphLoad?.value else { return nil }
        return graph.nodes.first { $0.id == selectedNodeId }
    }
}

final class StarmapTasks {
    var graphGeneration = 0
    var detailGeneration = 0
}

extension HermesAppModel {
    var starmapScopeOptions: [CapabilityScopeOption] {
        capabilityScopeOptions.filter { hasRestAccess($0.scope.gatewayId) }
    }

    var canShowStarmap: Bool {
        presentedSecureInput == nil && !hasOpenSheet && !starmapScopeOptions.isEmpty
    }

    @discardableResult
    func ensureStarmapScope() -> ProfileScope? {
        let options = starmapScopeOptions.map(\.scope)
        if let current = starmap.scope, options.contains(current) {
            return current
        }
        let focused = focusedTab.map { ProfileScope(gatewayId: $0.gatewayId, profile: $0.profile) }
        let next = focused.flatMap { options.contains($0) ? $0 : nil } ?? options.first
        if next != starmap.scope {
            selectStarmapScope(next)
        }
        return starmap.scope
    }

    /// Never falls back to another gateway if the selected gateway disconnected mid-dialog.
    func starmapWriteScope() -> ProfileScope? {
        guard let scope = starmap.scope,
              starmapScopeOptions.contains(where: { $0.scope == scope })
        else { return nil }
        return scope
    }

    func showStarmap(scope requested: ProfileScope? = nil) {
        guard opensSheetsNow else { return }
        if !starmap.shown, hasOpenSheet { return }
        if let requested, starmapScopeOptions.contains(where: { $0.scope == requested }) {
            selectStarmapScope(requested)
        } else {
            ensureStarmapScope()
        }
        starmap.shown = true
        starmap.error = nil
        Task { await loadStarmapGraph(force: starmap.graphLoad == nil) }
    }

    func closeStarmap() {
        starmap.shown = false
        starmap.confirmation = nil
    }

    func selectStarmapScope(_ scope: ProfileScope?) {
        guard starmap.scope != scope else { return }
        starmapTasks.graphGeneration &+= 1
        starmapTasks.detailGeneration &+= 1
        starmap.scope = scope
        starmap.graphLoad = nil
        starmap.selectedNodeId = nil
        starmap.detailLoad = nil
        starmap.draftContent = ""
        starmap.editingContent = false
        starmap.confirmation = nil
        starmap.error = nil
        starmap.notice = nil
        starmap.categoryFilter = nil
        resetStarmapViewport()
        if starmap.shown, scope != nil {
            Task { await loadStarmapGraph(force: true) }
        }
    }

    func resetStarmapViewport() {
        starmap.zoom = 1.0
        starmap.panX = 0
        starmap.panY = 0
    }

    func adjustStarmapZoom(by delta: Double) {
        starmap.zoom = max(0.4, min(2.5, starmap.zoom + delta))
    }

    func loadStarmapGraph(force: Bool = false) async {
        guard let scope = starmap.scope, isConnected(scope.gatewayId) else {
            starmap.graphLoad = .failed("Gateway is disconnected.")
            return
        }
        guard hasRestAccess(scope.gatewayId) else {
            starmap.graphLoad = .failed("Star Map requires a REST-capable gateway credential.")
            return
        }
        if !force, case .loaded = starmap.graphLoad { return }
        starmapTasks.graphGeneration &+= 1
        let gen = starmapTasks.graphGeneration
        starmap.graphLoad = .loading
        starmap.error = nil
        do {
            let graph = try await client.starmapGraph(gatewayId: scope.gatewayId, profile: scope.profile)
            guard starmapTasks.graphGeneration == gen, starmap.scope == scope else { return }
            starmap.graphLoad = .loaded(graph)
            if let sel = starmap.selectedNodeId, !graph.nodes.contains(where: { $0.id == sel }) {
                starmap.selectedNodeId = nil
                starmap.detailLoad = nil
                starmap.editingContent = false
            }
        } catch {
            guard starmapTasks.graphGeneration == gen, starmap.scope == scope else { return }
            starmap.graphLoad = .failed(error.hermesMessage)
        }
    }

    func selectStarmapNode(_ id: String?) {
        starmapTasks.detailGeneration &+= 1
        starmap.selectedNodeId = id
        starmap.editingContent = false
        starmap.confirmation = nil
        starmap.error = nil
        starmap.notice = nil
        guard let id, !id.isEmpty else {
            starmap.detailLoad = nil
            starmap.draftContent = ""
            return
        }
        Task { await loadStarmapNodeDetail(id: id) }
    }

    func loadStarmapNodeDetail(id: String) async {
        guard let scope = starmap.scope, isConnected(scope.gatewayId) else { return }
        guard hasRestAccess(scope.gatewayId) else { return }
        let gen = starmapTasks.detailGeneration
        starmap.detailLoad = .loading
        do {
            let detail = try await client.starmapNodeDetail(gatewayId: scope.gatewayId, profile: scope.profile, id: id)
            guard starmapTasks.detailGeneration == gen, starmap.scope == scope, starmap.selectedNodeId == id else { return }
            if detail.ok {
                starmap.detailLoad = .loaded(detail)
                starmap.draftContent = detail.content ?? ""
            } else {
                starmap.detailLoad = .failed(detail.message ?? "Could not load node details.")
            }
        } catch {
            guard starmapTasks.detailGeneration == gen, starmap.scope == scope, starmap.selectedNodeId == id else { return }
            starmap.detailLoad = .failed(error.hermesMessage)
        }
    }

    func requestStarmapSaveEdit() {
        guard let node = starmap.selectedNode else { return }
        let content = starmap.draftContent
        starmap.error = nil
        starmap.notice = nil
        starmap.confirmation = .saveEdit(id: node.id, label: node.label, content: content)
    }

    func requestStarmapDeleteNode() {
        guard let node = starmap.selectedNode else { return }
        starmap.error = nil
        starmap.notice = nil
        if node.pinned {
            starmap.error = "Pinned skills cannot be archived from the Star Map."
            return
        }
        starmap.confirmation = .deleteNode(id: node.id, label: node.label, kind: node.kind)
    }

    func confirmStarmapAction(_ action: StarmapConfirmAction) async {
        starmap.confirmation = nil
        guard let scope = starmapWriteScope() else {
            starmap.error = "Gateway disconnected before applying Star Map change."
            return
        }
        guard hasRestAccess(scope.gatewayId) else {
            starmap.error = "Star Map edits require a REST-capable gateway credential."
            return
        }
        starmap.saving = true
        starmap.error = nil
        starmap.notice = nil
        defer { starmap.saving = false }
        do {
            switch action {
            case .saveEdit(let id, let label, let content):
                let result = try await client.starmapNodeEdit(
                    gatewayId: scope.gatewayId,
                    profile: scope.profile,
                    id: id,
                    content: content
                )
                guard starmap.scope == scope else { return }
                if result.ok {
                    starmap.editingContent = false
                    starmap.notice = result.message ?? "Saved \"\(label)\"."
                    await loadStarmapNodeDetail(id: id)
                    await loadStarmapGraph(force: true)
                } else {
                    starmap.error = result.message ?? "Could not save changes to \"\(label)\"."
                }
            case .deleteNode(let id, let label, _):
                let result = try await client.starmapNodeDelete(
                    gatewayId: scope.gatewayId,
                    profile: scope.profile,
                    id: id
                )
                guard starmap.scope == scope else { return }
                if result.ok {
                    if starmap.selectedNodeId == id {
                        starmap.selectedNodeId = nil
                        starmap.detailLoad = nil
                        starmap.editingContent = false
                        starmap.draftContent = ""
                    }
                    starmap.notice = result.message ?? "Removed \"\(label)\"."
                    await loadStarmapGraph(force: true)
                } else {
                    starmap.error = result.message ?? "Could not remove \"\(label)\"."
                }
            }
        } catch {
            guard starmap.scope == scope else { return }
            starmap.error = error.hermesMessage
        }
    }

    func resetStarmapOnDisconnect(gatewayId: String? = nil) {
        if let gatewayId, starmap.scope?.gatewayId != gatewayId { return }
        starmapTasks.graphGeneration &+= 1
        starmapTasks.detailGeneration &+= 1
        starmap.scope = nil
        starmap.graphLoad = nil
        starmap.selectedNodeId = nil
        starmap.detailLoad = nil
        starmap.editingContent = false
        starmap.confirmation = nil
        starmap.saving = false
    }
}
