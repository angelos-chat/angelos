import HermesCore
import SwiftUI

/// What a list tab can push: a chat and its workspace (with a changed file's diff and a process's
/// output), a project's chats, Archived Chats, or a gateway's cron jobs.
enum ChatRoute: Hashable {
    case chat(HermesAppModel.ChatTab.ID)
    case workspace(HermesAppModel.ChatTab.ID)
    case fileDiff(HermesAppModel.ChatTab.ID, ReviewFile)
    case processOutput(HermesAppModel.ChatTab.ID, processId: String)
    case project(ProfileScope, groupId: String)
    case archivedChats
    case allBots
    case botChats(String)
    case cronJobs(gatewayId: String)
    case cronJob(gatewayId: String, entryId: String)
    case groupRoom(GroupRoomRef)

    /// The chat a screen belongs to: the chat itself, or the chat whose workspace it is part of.
    var tabId: HermesAppModel.ChatTab.ID? {
        switch self {
        case .chat(let id), .workspace(let id), .fileDiff(let id, _), .processOutput(let id, _): id
        case .project, .archivedChats, .allBots, .botChats, .cronJobs, .cronJob, .groupRoom: nil
        }
    }
}

/// The phone's navigation: what each list tab's stack has pushed, kept here (not in the stacks)
/// so a notice can push a chat on any of them (`RootView`). The phone shows one chat at a time;
/// the tab bar hides inside a chat and its workspace, so only one tab's stack can hold chats, but
/// the model is told about all of them so a chat stays open while any stack holds it (also under
/// its workspace), and which one is on screen (none while its workspace covers it).
@MainActor
@Observable
final class ShownChats {
    /// Each list tab's stack, by its `ChatStack` id.
    private(set) var paths: [String: [ChatRoute]] = [:]

    func path(_ stack: String) -> [ChatRoute] {
        paths[stack] ?? []
    }

    func setPath(_ routes: [ChatRoute], for stack: String) {
        paths[stack] = routes
    }

    /// Show `route` on `stack`: back to it when the stack holds it already (`ScreenStack`), on top
    /// otherwise.
    func push(_ route: ChatRoute, on stack: String) {
        let current = paths[stack] ?? []
        let next = ScreenStack.showing(route, on: current)
        if next != current { paths[stack] = next }
    }

    /// Take the screens of every chat that is not in `open` off the stacks, wherever they are. A
    /// closed chat can be under another one (an empty draft left with "+", or for a running chat):
    /// left there, Back would show its dead screen, and the screen itself cannot leave (`dismiss`
    /// pops the one on top).
    func removeChats(notIn open: Set<HermesAppModel.ChatTab.ID>) {
        remove { route in route.tabId.map { !open.contains($0) } ?? false }
    }

    /// Take `route` off every stack that holds it.
    func remove(_ route: ChatRoute) {
        remove { $0 == route }
    }

    private func remove(where gone: (ChatRoute) -> Bool) {
        for (stack, routes) in paths where routes.contains(where: gone) {
            paths[stack] = routes.filter { !gone($0) }
        }
    }

    /// Every chat a stack holds, with the ones whose workspace it holds.
    var chats: Set<HermesAppModel.ChatTab.ID> {
        Set(paths.values.joined().compactMap(\.tabId))
    }

    /// The chat on top of `stack`, the one on screen while its tab is in front.
    func chatOnTop(of stack: String?) -> HermesAppModel.ChatTab.ID? {
        guard let stack, case .chat(let id)? = paths[stack]?.last else { return nil }
        return id
    }

    /// The chat whose Workspace is on top of `stack`, while its tab is in front (D5).
    func workspaceOnTop(of stack: String?) -> HermesAppModel.ChatTab.ID? {
        guard let stack, case .workspace(let id)? = paths[stack]?.last else { return nil }
        return id
    }
}

extension EnvironmentValues {
    /// Push a screen on the list tab's stack (Archived Chats from a toolbar menu).
    @Entry var pushRoute: ((ChatRoute) -> Void)?
}

/// Keeps this window's stacks free of closed chats (deleted ones, empty drafts the owner left) and
/// of group rooms that ended, also when another window closed them. Its own modifier, so only this
/// reads the model's tabs and rooms and not the whole `RootView`.
struct ClosedChatsRemover: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    let navigation: ShownChats

    func body(content: Content) -> some View {
        content.onChange(of: Set(model.tabs.map(\.id))) { _, open in
            navigation.removeChats(notIn: open)
        }
        .onChange(of: Set(model.groups.screens.keys)) { old, open in
            old.subtracting(open).forEach { navigation.remove(.groupRoom($0)) }
        }
    }
}

/// A list tab's navigation stack: its root, and every screen a list pushes. A chat pushed from
/// here (or a branch it opens) goes on this stack; chats left behind close once idle.
struct ChatStack<Root: View>: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(ShownChats.self) private var navigation
    let id: String
    @ViewBuilder let root: () -> Root

    var body: some View {
        // Read here so this stack redraws when its path changes from outside (a notice pushing a
        // chat), not only when the stack itself pushes or pops.
        let _ = navigation.path(id)
        NavigationStack(path: path) {
            root()
                .navigationDestination(for: ChatRoute.self) { route in
                    switch route {
                    case .chat(let tabId):
                        ChatView(tabId: tabId)
                    case .workspace(let tabId):
                        WorkspaceView(tabId: tabId)
                    case let .fileDiff(tabId, file):
                        FileDiffView(tabId: tabId, file: file)
                    case let .processOutput(tabId, processId):
                        ProcessOutputView(tabId: tabId, processId: processId)
                    case let .project(scope, groupId):
                        ProjectDetailView(scope: scope, groupId: groupId)
                    case .archivedChats:
                        ArchivedChatsView()
                    case .allBots:
                        BotsList()
                    case .botChats(let id):
                        BotChatsPage(botId: id)
                    case .cronJobs(let gatewayId):
                        CronJobsView(gatewayId: gatewayId)
                    case let .cronJob(gatewayId, entryId):
                        CronJobDetailView(gatewayId: gatewayId, entryId: entryId)
                    case let .groupRoom(ref):
                        GroupRoomView(ref: ref)
                    }
                }
        }
        .environment(\.showChat) { tabId in
            // "+" in an empty draft closes it: the new chat takes its place in one step.
            navigation.removeChats(notIn: Set(model.tabs.map(\.id)))
            navigation.push(.chat(tabId), on: id)
        }
        .environment(\.pushRoute) { route in
            navigation.push(route, on: id)
        }
    }

    /// This stack's screens. The model hears of changes from `RootView`, which knows which tab is
    /// in front.
    private var path: Binding<[ChatRoute]> {
        Binding(get: { navigation.path(id) }, set: { navigation.setPath($0, for: id) })
    }
}
