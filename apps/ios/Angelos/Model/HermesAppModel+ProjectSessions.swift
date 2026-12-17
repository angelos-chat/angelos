import HermesCore

/// A project's own chats (`projectSessions`), read and paged by the core's list rules
/// (`projectListShown` and its siblings): a refresh during "Load older" supersedes it, a refresh
/// during a refresh is queued, "Load older" during any read is ignored, an answer to a superseded
/// read is dropped, and a refused cursor reads the first page again.
extension HermesAppModel {
    /// The chats a profile's projects group: its own sessions without cron runs or archived ones.
    /// Pinned chats stay in their project here.
    func projectSessions(_ scope: ProfileScope) -> [SessionSummary] {
        let group = (sidebar[scope.gatewayId] ?? []).first { $0.profile.name == scope.profile }
        return (group?.conversationSessions ?? []).filter { !$0.archived }
    }

    /// The own chats read for `scope`'s projects, by project id.
    func projectSessionPages(_ scope: ProfileScope) -> [String: ProjectSessionsPage] {
        var pages: [String: ProjectSessionsPage] = [:]
        for (ref, list) in projectLists where ref.scope == scope {
            if let page = list.page { pages[ref.projectId] = page }
        }
        return pages
    }

    func projectList(_ ref: ProjectRef) -> ProjectList {
        projectLists[ref] ?? ProjectList()
    }

    /// A project came on screen. Its own chats are read unless they are held and the lists did not
    /// move since: the sidebar's rows hold only some of them, so a project grouped from those alone
    /// can miss its newest chat. While it shows, they are read again whenever the lists move.
    func showProject(_ ref: ProjectRef) async {
        shownProjects.insert(ref)
        let step = projectListShown(list: projectList(ref))
        projectLists[ref] = step.list
        if let read = step.read { await stepProject(ref, read) }
    }

    /// The project left the screen: when the lists move it is marked stale, and read when it shows.
    func hideProject(_ ref: ProjectRef) {
        shownProjects.remove(ref)
    }

    /// "Load Older Chats": the page after the last one read; ignored while a read is on its way.
    func loadOlderProjectSessions(_ ref: ProjectRef) async {
        let step = projectListOlder(list: projectList(ref))
        projectLists[ref] = step.list
        if let read = step.read { await stepProject(ref, read) }
    }

    /// The lists moved (a sidebar or project tree read): the projects on screen read their chats
    /// again, the others held are marked stale.
    func projectListsMoved(gatewayId: String, scope: ProfileScope? = nil) async {
        let refs = Set(projectLists.keys).union(shownProjects)
            .filter { $0.scope.gatewayId == gatewayId && (scope == nil || $0.scope == scope) }
        var reads: [(ProjectRef, ProjectRead)] = []
        for ref in refs {
            let step = projectListMoved(list: projectList(ref), shown: shownProjects.contains(ref))
            projectLists[ref] = step.list
            if let read = step.read { reads.append((ref, read)) }
        }
        guard !reads.isEmpty else { return }
        await withTaskGroup(of: Void.self) { group in
            for (ref, read) in reads {
                group.addTask { await self.stepProject(ref, read) }
            }
        }
    }

    /// Sends `initialRead` (its list was already committed on the main actor) and feeds its answer
    /// back through the core's list rules (an answer to a read superseded meanwhile is dropped, and
    /// an answer may name one more read).
    private func stepProject(_ ref: ProjectRef, _ initialRead: ProjectRead) async {
        var read: ProjectRead? = initialRead
        while let current = read {
            let answer: ProjectSessionsRead?
            if isShutDown || !isConnected(ref.scope.gatewayId) {
                answer = nil
            } else {
                let lifecycle = lifecycleGeneration
                answer = try? await client.projectSessions(
                    gatewayId: ref.scope.gatewayId, profile: ref.scope.profile, projectId: ref.projectId,
                    cursor: current.cursor, limit: current.limit)
                guard isLifecycleActive(lifecycle), gateway(ref.scope.gatewayId) != nil else { return }
            }
            let next = projectListAnswered(list: projectList(ref), generation: current.generation, answer: answer)
            projectLists[ref] = next.list
            read = next.read
        }
    }
}
