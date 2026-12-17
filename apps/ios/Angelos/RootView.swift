import HermesCore
import SwiftUI

extension EnvironmentValues {
    /// Window identifier propagated from `RootView` so nested presenters (such as Bot Screen's
    /// `.fullScreenCover`) share the same per-window modal source of truth.
    @Entry var modalWindowId: String = ""
    /// Switches the hosting window's `TabView` to Kanban (e.g. Chats' "View all N").
    @Entry var openKanbanTab: (() -> Void)? = nil
}

/// Single `.sheet(item:onDismiss:)` presenter shared by `RootView` (`onCover: false`) and
/// `GroupBotScreenView` (`onCover: true`). Only one attachment point is active per window at a
/// time, driven by `model.activeModal(window:onCover:)`. Each window tracks whether the current
/// active sheet actually mounted (`modalDidAppear`) and raises its `dismissing` fence only when a
/// mounted sheet clears, so the next queued modal (or deferred cover dismissal) waits for
/// `onDismiss` (`modalDidDismiss(window:)`) without deadlocking unmounted transient modals.
struct AppModalSheetPresenter: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    let window: String
    let onCover: Bool

    func body(content: Content) -> some View {
        content.sheet(item: modal, onDismiss: {
            model.modalDidDismiss(window: window)
        }) { modal in
            sheetContent(for: modal)
                .environment(\.modalWindowId, window)
                .onAppear {
                    model.modalDidAppear(modal, window: window)
                }
        }
    }

    @ViewBuilder
    private func sheetContent(for modal: AppModal) -> some View {
        switch modal {
        case .gatewayEditor(let target):
            GatewayEditorView(
                existing: target.gatewayId.flatMap { model.gateway($0) },
                linkToken: target.linkToken,
                defaultMakeActive: target.linkToken != nil
                    ? model.defaultMakeActiveForNewP2pGateway(source: .externalLink)
                    : false,
                modalTarget: target,
                presentedOnCover: onCover
            )
        case .sshHostKey(let gatewayId, _), .sshPassphrase(let gatewayId):
            SshPromptView(gatewayId: gatewayId)
                .modifier(ModelNoticeAndErrorOverlay(enabled: true))
        case .secureInput(let request):
            SecureInputSheet(request: request)
                .modifier(ModelNoticeAndErrorOverlay(enabled: true))
        case .openFile(let file):
            FileViewerSheet(file: file)
                .modifier(ModelNoticeAndErrorOverlay(enabled: true))
        case .moveProject(let target):
            MoveProjectSheet(target: target)
        case .projectEditor(let request):
            ProjectEditorSheet(request: request)
                .modifier(ModelNoticeAndErrorOverlay(enabled: true))
        case .projectFolders(let request):
            ProjectFoldersSheet(request: request)
                .modifier(ModelNoticeAndErrorOverlay(enabled: true))
        case .repoReview(let request):
            RepoReviewSheet(request: request)
                .modifier(ModelNoticeAndErrorOverlay(enabled: true))
        }
    }

    private var modal: Binding<AppModal?> {
        Binding(
            get: { model.activeModal(window: window, onCover: onCover) },
            set: { next in
                guard next == nil else { return }
                model.dismissActiveModalByUser(window: window, onCover: onCover)
            }
        )
    }
}

/// The app's shell: the macOS sidebar's tabs along the bottom, as on Android.
struct RootView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var navigation = ShownChats()
    @State private var toastStore = PromptToastStore()
    @State private var rootSize: CGSize = .zero
    @SceneStorage("root.selectedTab") private var persistedTab: String = RootTabKind.chats.rawValue
    @State private var tab = RootTabKind.chats
    /// This window's name in the model's per-window report (`showingChats`).
    @State private var window = UUID().uuidString
    @State private var sceneSessionId: String? = nil
    @State private var pendingKanbanTask: KanbanTaskRevealRequest? = nil

    var body: some View {
        TabView(selection: $tab) {
            Tab("Chats", systemImage: "bubble.left.and.bubble.right", value: RootTabKind.chats) {
                ChatsView()
            }
            Tab("Projects", systemImage: "folder", value: RootTabKind.projects) {
                ProjectsView()
            }
            Tab("Telegram", systemImage: "paperplane", value: RootTabKind.telegram) {
                MessagingView()
            }
            if model.isKanbanTabShown {
                Tab("Kanban", systemImage: "rectangle.split.3x1", value: RootTabKind.kanban) {
                    KanbanView(pendingTask: $pendingKanbanTask)
                }
                .badge(model.kanban.needs.count)
            }
            Tab("Settings", systemImage: "gearshape", value: RootTabKind.settings) {
                SettingsView(editor: gatewayEditor)
            }
        }
        // The model hears which chats the stacks hold (they stay open) and which one is on screen:
        // a request there neither notifies nor shows the banner, and showing a chat clears its notices.
        .onAppear {
            tab = RootTabKind.tabAfterKanbanVisibilityChange(
                selected: RootTabKind.recover(persistedRawValue: persistedTab),
                kanbanShown: model.isKanbanTabShown
            )
            persistedTab = tab.rawValue
            reportShownChats()
        }
        .onChange(of: navigation.paths) { reportShownChats() }
        .onChange(of: tab) { _, next in
            persistedTab = next.rawValue
            reportShownChats()
        }
        .onChange(of: model.isKanbanTabShown) { _, shown in
            tab = RootTabKind.tabAfterKanbanVisibilityChange(selected: tab, kanbanShown: shown)
        }
        .onBotEditorRequest {
            if tab.stack == nil { tab = .chats }
        }
        // External `hermes-p2p://pair?code=...` links validate offline and enqueue into this
        // scene's own modal queue (cold launch and iPad multi-window safe, never auto-redeeming).
        .onOpenURL { url in
            if model.handleIncomingShareURL(url, inWindow: window) { return }
            model.handleIncomingPairingURL(url, inWindow: window)
        }
        // A notice or the banner opened a chat (on a launch from a notice, before this view was up).
        .onChange(of: model.chatToShow, initial: true) { _, tabId in
            guard let tabId else { return }
            model.chatToShow = nil
            show(tabId)
        }
        // Preview reveal request (D5): push or reuse `.workspace(tabId)` on the target window.
        .onChange(of: model.workspaceToShow, initial: true) { _, request in
            guard let request, request.window == nil || request.window == window else { return }
            model.workspaceToShow = nil
            showWorkspace(request.tabId)
        }
        // Kanban tap routing (K3 D9): switch the receiving window to Kanban and hand the target to its scene.
        .onChange(of: model.kanbanTaskToShow, initial: true) { _, _ in claimKanbanTaskToShow() }
        .onChange(of: sceneSessionId) { _, _ in claimKanbanTaskToShow() }
        .modifier(AppModalSheetPresenter(window: window, onCover: false))
        .modifier(PermissionOnboardingPresenter(window: window))
        .modifier(GroupBotScreenPresenter())
        .modifier(BotEditorPresenter(stack: tab.stack ?? RootTabKind.chatsStack))
        .modifier(GroupCreatePresenter(stack: tab.stack ?? RootTabKind.chatsStack))
        .modifier(ClosedChatsRemover(navigation: navigation))
        .modifier(RootQuestions(window: window))
        .commandPalette(navigation: navigation, stack: tab.stack) { tab = .settings }
        .onGeometryChange(for: CGSize.self) { $0.size } action: { rootSize = $0 }
        .onChange(of: navigation.chats) { _, active in
            toastStore.prune(keeping: active)
        }
        // Single per-window prompt notice overlay: covers every tab including
        // Settings and Kanban without duplicate announcements from hidden navigation stacks.
        .overlay(alignment: .top) {
            RootPromptNoticeOverlay(
                navigation: navigation,
                tab: tab,
                containerSize: rootSize,
                toastStore: toastStore
            )
        }
        .overlay(alignment: .top) {
            VStack(spacing: 6) {
                if model.rootOwnsFeedback(inWindow: window), let notice = model.lastNotice {
                    NoticeToast(text: notice, nonce: model.lastNoticeNonce) {
                        if model.lastNotice == notice { model.lastNotice = nil }
                    }
                    .transition(Self.bannerTransition(reduceMotion: reduceMotion))
                }
            }
        }
        // Reduce Motion: banners appear in place (nothing slides, nor what they push down).
        .animation(reduceMotion ? nil : Motion.spring, value: model.lastNotice)
        .onChange(of: scenePhase) { _, phase in
            // Track the last-activated window for newly arriving global prompts.
            // Foreground and Local-Network redials are owned solely by `AngelosApp`
            // (`model.appDidBecomeActive()`).
            if phase == .active {
                model.windowActivated(window)
            }
        }
        // Only tear down window chat/modal state on real scene disconnection
        // (`UIScene.didDisconnectNotification` matched to this scene's session), never on
        // `RootView.onDisappear` (which iOS can fire when presenting Bot Screen's `.fullScreenCover`).
        .background(SceneDisconnectObserver(onAttach: { sceneSessionId = $0 }) {
            model.windowClosed(window)
        })
        .environment(\.modalWindowId, window)
        .environment(\.openKanbanTab) { if model.isKanbanTabShown { tab = .kanban } }
        // Outermost, so the presenters above (the bot editor pushes a chat) see it too.
        .environment(toastStore)
        .environment(navigation)
    }

    /// A banner or toast comes down from the top; under Reduce Motion it fades in place.
    static func bannerTransition(reduceMotion: Bool) -> AnyTransition {
        reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity)
    }

    private func reportShownChats() {
        model.showingChats(
            navigation.chats,
            onScreen: navigation.chatOnTop(of: tab.stack),
            workspaceOnScreen: navigation.workspaceOnTop(of: tab.stack),
            window: window
        )
    }

    /// Show a chat a notice opened: on the stack of the tab in front, or on Chats from a tab
    /// without one (Settings).
    private func show(_ tabId: HermesAppModel.ChatTab.ID) {
        guard model.tab(tabId) != nil else { return }
        let target = RootTabKind.targetStackForChatPush(from: tab)
        if tab != target.tab { tab = target.tab }
        navigation.push(.chat(tabId), on: target.stack)
    }

    /// Push or reuse a chat's Workspace route on the front stack (D5).
    private func showWorkspace(_ tabId: HermesAppModel.ChatTab.ID) {
        guard model.tab(tabId) != nil else { return }
        let target = RootTabKind.targetStackForChatPush(from: tab)
        if tab != target.tab { tab = target.tab }
        navigation.push(.workspace(tabId), on: target.stack)
    }

    private func claimKanbanTaskToShow() {
        guard let request = model.claimKanbanTaskToShow(window: window, sceneSessionId: sceneSessionId) else { return }
        pendingKanbanTask = request
        if tab != .kanban { tab = .kanban }
    }

    /// Routes `SettingsView`'s gateway editor requests through the model's single modal queue.
    private var gatewayEditor: Binding<GatewayEditorTarget?> {
        Binding(
            get: {
                if case .gatewayEditor(let target) = model.activeModal(window: window) {
                    return target
                }
                return nil
            },
            set: { target in
                if let target {
                    model.presentGatewayEditor(target, inWindow: window)
                } else if case .gatewayEditor = model.activeModal(window: window) {
                    model.dismissActiveModal(window: window)
                }
            }
        )
    }
}

/// Hosts the single per-window `PromptToastOverlay` in its own view so observing
/// `model.sessionMarks` and chat entries does not invalidate `RootView.body`.
private struct RootPromptNoticeOverlay: View {
    @Environment(HermesAppModel.self) private var model
    let navigation: ShownChats
    let tab: RootTabKind
    let containerSize: CGSize
    let toastStore: PromptToastStore

    var body: some View {
        let onTop = navigation.chatOnTop(of: tab.stack)
        let visible = Set([
            onTop.flatMap { model.tab($0) }?.ref,
            model.splitTabId.flatMap { model.tab($0) }?.ref,
        ].compactMap { $0 })
        PromptToastOverlay(
            notices: model.promptNotices(board: toastStore.board, visible: visible),
            containerSize: containerSize,
            localSheetOpen: onTop.map { toastStore.localSheetsOpen.contains($0) } ?? false,
            chatOpen: onTop != nil,
            state: toastStore.noticeBinding,
            open: { notice in
                toastStore.reveal = PromptReveal(notice)
                model.openSessionFromNotification(notice.ref)
            }
        )
    }
}

/// The questions the app asks over everything: an error, a guarded model, a confirmation (with
/// Compress's optional focus), a rename, and whether a link from a chat opens.
private struct RootQuestions: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    let window: String
    @State private var renameText = ""
    @State private var focusText = ""

    func body(content: Content) -> some View {
        content
            .alert("Something Went Wrong", isPresented: errorShown) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(model.lastError ?? "")
            }
            .modelSwitchNoticeCard(
                item: model.modelConfirmation,
                notice: { $0.notice },
                onCancel: { model.modelConfirmation = nil },
                onConfirm: { pending in
                    model.modelConfirmation = nil
                    Task { await model.confirmModelSwitch(pending) }
                }
            )
            .alert(model.pendingConfirmation?.heading ?? "", isPresented: confirmationShown, presenting: model.pendingConfirmation) { pending in
                if pending.acceptsFocus {
                    TextField("Keep details about… (optional)", text: $focusText)
                }
                Button(pending.confirmLabel, role: pending.isDestructive ? .destructive : nil) {
                    let focus = focusText
                    Task { await model.confirm(pending, focus: focus) }
                }
                Button("Cancel", role: .cancel) {}
            } message: { pending in
                Text(pending.message)
            }
            .onChange(of: model.pendingConfirmation?.id) { focusText = "" }
            .alert(model.renameRequest?.heading ?? "", isPresented: renameShown, presenting: model.renameRequest) { request in
                TextField(renamePlaceholder(request), text: $renameText)
                Button("Save") {
                    let name = renameText
                    Task { _ = await model.commitRename(request, to: name) }
                }
                .disabled(isProject(request) && renameText.trimmingCharacters(in: .whitespaces).isEmpty)
                Button("Cancel", role: .cancel) {}
            } message: { request in
                renameMessage(request)
            }
            .onChange(of: model.renameRequest?.id) { renameText = model.renameRequest?.current ?? "" }
            .alert("Open Link?", isPresented: chatLinkShown, presenting: model.pendingChatLink) { link in
                Button("Open") { model.openPendingChatLink(link) }
                Button("Always Open Links to \(link.site)") { model.openPendingChatLink(link, trustSite: true) }
                Button("Copy Link") {
                    UIPasteboard.general.string = link.url.absoluteString
                    model.lastNotice = "Link copied."
                }
                Button("Cancel", role: .cancel) {}
            } message: { link in
                Text(verbatim: link.url.absoluteString)
            }
    }

    private var chatLinkShown: Binding<Bool> {
        Binding(get: { model.pendingChatLink != nil }, set: { if !$0 { model.pendingChatLink = nil } })
    }

    private var errorShown: Binding<Bool> {
        Binding(
            get: { model.rootOwnsFeedback(inWindow: window) && model.lastError != nil },
            set: { if !$0 { model.lastError = nil } }
        )
    }

    private var confirmationShown: Binding<Bool> {
        Binding(
            get: {
                guard model.pendingConfirmation != nil else { return false }
                if let open = model.rail.openFile, model.sheetOwnsWriteConfirmation(for: open) { return false }
                return true
            },
            set: { if !$0 { model.pendingConfirmation = nil } }
        )
    }

    private var renameShown: Binding<Bool> {
        Binding(get: { model.renameRequest != nil }, set: { if !$0 { model.renameRequest = nil } })
    }

    private func renamePlaceholder(_ request: RenameRequest) -> String {
        switch request {
        case .session: "Untitled chat"
        case .project: "Project name"
        case .topic: "Topic name"
        }
    }

    private func isProject(_ request: RenameRequest) -> Bool {
        if case .project = request { true } else { false }
    }

    @ViewBuilder
    private func renameMessage(_ request: RenameRequest) -> some View {
        switch request {
        case .session: Text("Leave it empty to clear the title; the gateway names the chat again.")
        case .project: Text("")
        case .topic: Text("Saved in Hermes’s settings on the server, so every device sees it. Hermes itself uses it after its next restart. Leave it empty to clear it.")
        }
    }
}

/// Presents `model.lastNotice` (as a top `NoticeToast`) and `model.lastError` (as an alert) on
/// presented sheets and full-screen covers so busy/pairing-in-progress notices and rejected-link
/// errors remain visible while `GatewayEditorView` or another modal is open (Agy 5).
struct ModelNoticeAndErrorOverlay: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let enabled: Bool

    func body(content: Content) -> some View {
        content
            .overlay(alignment: .top) {
                if enabled, let notice = model.lastNotice {
                    NoticeToast(text: notice, nonce: model.lastNoticeNonce) {
                        if model.lastNotice == notice { model.lastNotice = nil }
                    }
                    .transition(RootView.bannerTransition(reduceMotion: reduceMotion))
                }
            }
            .animation(reduceMotion ? nil : Motion.spring, value: model.lastNotice)
            .alert("Something Went Wrong", isPresented: errorShown) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(model.lastError ?? "")
            }
    }

    private var errorShown: Binding<Bool> {
        Binding(
            get: { enabled && model.lastError != nil },
            set: { if !$0 { model.lastError = nil } }
        )
    }
}

/// A finished action's short confirmation ("Saved “report.pdf”"), for a few seconds over the top
/// of the screen; a tap hides it at once.
struct NoticeToast: View {
    let text: String
    let nonce: Int
    let dismiss: () -> Void

    var body: some View {
        Text(text)
            .font(AppFont.ui(.callout, .medium))
            .multilineTextAlignment(.center)
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .background(.regularMaterial, in: Capsule())
            .shadow(color: .black.opacity(0.12), radius: 6, y: 2)
            .padding(.horizontal, 24)
            .padding(.top, 4)
            .onTapGesture(perform: dismiss)
            .task(id: nonce) {
                AccessibilityNotification.Announcement(text).post()
                // Cancelled (the same notice again, a new nonce): the newer task keeps it up.
                do { try await Task.sleep(for: .seconds(2.5)) } catch { return }
                dismiss()
            }
    }
}
