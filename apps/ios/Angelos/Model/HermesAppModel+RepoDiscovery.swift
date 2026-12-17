import Foundation
import HermesCore

/// Detecting git repos as projects. The gateway walks its own disk (`projects.discover_repos`);
/// the app lists repos no stored project holds yet and the user picks which to add. Repos the
/// user turns down are remembered per profile and not offered again.
extension HermesAppModel {
    private static let dismissedReposKey = "dismissedRepoRoots"

    private func dismissalKey(_ scope: ProfileScope) -> String { "\(scope.gatewayId)|\(scope.profile)" }

    /// Roots the user said no to for this profile.
    func dismissedRepoRoots(_ scope: ProfileScope) -> Set<String> {
        let all = defaults.dictionary(forKey: Self.dismissedReposKey) as? [String: [String]] ?? [:]
        return Set(all[dismissalKey(scope)] ?? [])
    }

    private func dismissRepos(_ roots: [String], _ scope: ProfileScope) {
        var all = defaults.dictionary(forKey: Self.dismissedReposKey) as? [String: [String]] ?? [:]
        all[dismissalKey(scope), default: []] = Array(dismissedRepoRoots(scope).union(roots)).sorted()
        defaults.set(all, forKey: Self.dismissedReposKey)
    }

    /// Whether a stored project already holds `root` (as a folder, or a folder inside it).
    private func isHeldByStoredProject(_ root: String, _ scope: ProfileScope) -> Bool {
        let want = root.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        return (storedProjects[scope]?.value ?? []).contains { project in
            project.folders.contains { folder in
                let have = folder.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
                return have == want || have.hasPrefix(want + "/")
            }
        }
    }

    /// Ask the gateway for its repos and keep the ones to suggest. A gateway without the method,
    /// or one that fails, simply suggests nothing.
    func scanRepos(_ scope: ProfileScope) async {
        guard !isShutDown, isConnected(scope.gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        scannedRepoScopes.insert(scope)
        guard let found = try? await client.discoverRepos(gatewayId: scope.gatewayId, profile: scope.profile, scan: true),
              isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil
        else { return }
        let dismissed = dismissedRepoRoots(scope)
        repoSuggestions[scope] = found.repos
            .filter { !dismissed.contains($0.root) && !isHeldByStoredProject($0.root, scope) }
            .sorted { ($0.lastActive ?? 0, $0.root) > ($1.lastActive ?? 0, $1.root) }
    }

    /// Open the review in `window`, scanning again first when asked (the menu item does).
    /// Revalidates the destination window after the async scan so a scan completing after its
    /// originating window closed cancels cleanly instead of recreating closed window state.
    func requestRepoReview(_ scope: ProfileScope, rescan: Bool = false, inWindow window: String? = nil) async {
        guard !isShutDown, opensSheetsNow, gateway(scope.gatewayId) != nil else { return }
        let lifecycle = lifecycleGeneration
        let requested = window.flatMap { $0.isEmpty ? nil : $0 }
        let origin = requested ?? activeModalWindowId
        if let origin, closedModalWindows.contains(origin) { return }
        let originWasRegistered = origin.map { windowActivationOrder.contains($0) } ?? false
        if rescan { await scanRepos(scope) }
        guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil, opensSheetsNow else { return }
        if let origin {
            if closedModalWindows.contains(origin) || (originWasRegistered && !windowActivationOrder.contains(origin)) {
                return
            }
        }
        enqueuePerWindowModal(.repoReview(RepoReviewRequest(scope: scope)), inWindow: origin)
    }

    /// Create a stored project for each chosen repo; `skipped` are not offered again. Answers how
    /// many were created.
    @discardableResult
    func addRepoProjects(_ scope: ProfileScope, chosen: [DiscoveredRepo], skipped: [DiscoveredRepo]) async -> Int {
        guard !isShutDown, gateway(scope.gatewayId) != nil else { return 0 }
        let lifecycle = lifecycleGeneration
        var created = 0
        var firstError: String?
        for repo in chosen {
            guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return created }
            do {
                _ = try await client.createProject(gatewayId: scope.gatewayId, profile: scope.profile,
                                                   name: repo.label.isEmpty ? URL(fileURLWithPath: repo.root).lastPathComponent : repo.label,
                                                   folder: repo.root, makeActive: false)
                created += 1
            } catch {
                firstError = firstError ?? error.hermesMessage
            }
        }
        guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return created }
        dismissRepos(skipped.map(\.root), scope)
        if let firstError { lastError = firstError }
        if created > 0 { lastNotice = created == 1 ? "Added 1 project." : "Added \(created) projects." }
        await refreshStoredProjects(scope)
        guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return created }
        await refreshProjects(gatewayId: scope.gatewayId)
        guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return created }
        let dismissed = dismissedRepoRoots(scope)
        repoSuggestions[scope] = (repoSuggestions[scope] ?? []).filter { r in
            !dismissed.contains(r.root) && !isHeldByStoredProject(r.root, scope)
        }
        return created
    }
}
