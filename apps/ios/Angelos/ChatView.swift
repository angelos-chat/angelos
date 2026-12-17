import HermesCore
import SwiftUI

/// One chat: its history, the live turn (thinking, text, tools), the questions it waits on, the
/// queue and the composer; over it, the top prompt toast, the other chats at work, and the ⋯
/// menu's way into its workspace. Laid out as the Mono chat surface draws it (sketch-chat README,
/// owner decisions 2026-12-12): turns with the orb beside their first part, cards over the
/// composer, the floating top prompt toast, and "New messages" when rows arrive while the reader is
/// away.
struct ChatView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(PromptToastStore.self) private var toastStore
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.showChat) private var showChat
    @Environment(\.pushRoute) private var pushRoute
    @Environment(\.modalWindowId) private var window
    let tabId: HermesAppModel.ChatTab.ID

    @State private var position = ScrollPosition(edge: .bottom)
    @State private var scroll = ChatScrollController()
    @State private var nearBottom = true
    /// Rows arrived while the reader was away from the end: the scroll button reads "New messages".
    @State private var unseenRows = false
    /// The history has settled at the bottom: until then a skeleton covers uncached loads, so
    /// the owner does not see the lazy rows land and the view jump.
    @State private var settled = false
    /// The waiting prompts' cards on screen: the scroll arrow wears its dot while one is not.
    @State private var visiblePrompts: Set<String> = []
    @State private var showingProcesses = false
    /// Drives a single header BotFace glance right after a local draft promotes to live.
    @State private var draftGlance = false

    var body: some View {
        Group {
            if let tab = model.tab(tabId) {
                chat(tab)
            } else {
                ContentUnavailableView("Chat Closed", systemImage: "bubble.left.and.text.bubble.right")
            }
        }
    }

    private func chat(_ tab: HermesAppModel.ChatTab) -> some View {
        let session = tab.ref.flatMap { model.sessionBox(for: $0) }
        let items = session?.groupedItems ?? []
        let running = session?.isRunning == true
        let owner = tab.ref.flatMap { model.botForChat($0) } ?? model.chatOwner(gatewayId: tab.gatewayId, profile: tab.profile)
        let waiting = (tab.ref.flatMap { model.sessionMarks[$0]?.pendingRequests } ?? 0) > 0
            || items.contains(where: \.isPendingPrompt) || session?.pendingSecureInputs.isEmpty == false
            || session?.unansweredRequests.isEmpty == false
        let error = session?.endsInError == true
        let lastIsToolGroup = items.last?.isToolGroup == true
        let trailingGroupId = lastIsToolGroup && running && session?.hasStreamingContent == false
            ? items.last?.id : nil
        let layouts = ChatThreadLayout.rows(items, running: running)
        let secure = session?.pendingSecureInputs ?? []
        // The chat's own prompts are answered in their cards; one out of view dots
        // the scroll arrow, and a notice tapped in another chat brings its card to the middle.
        let prompts = ChatPendingPrompts.prompts(entries: session?.entries ?? [], secureInputs: secure)
        let promptDot = !prompts.isEmpty && ChatPromptNotices.arrowDot(prompts, visibleRows: visiblePrompts)
        let pendingReveal = toastStore.reveal.flatMap { $0.ref == tab.ref ? $0 : nil }
        let revealRow = pendingReveal.flatMap { reveal in
            prompts.contains { ChatPromptNotices.rowId($0) == reveal.rowId } ? reveal.rowId : nil
        }
        let revealGone = pendingReveal != nil && revealRow == nil && session?.historyLoaded == true
        let toolsRunning = (session?.hasRunningTools ?? false) || lastIsToolGroup
        let liveShown = running && (session?.hasStreamingContent == true || !toolsRunning)
        // §3o.B: the copy under "Loading new messages…", or with the failure and Retry.
        let historyView = model.historyView(for: tab)
        let loadFailed = historyView.failure != nil
        let connectionState = model.state(for: tab.gatewayId)
        let isConnecting: Bool = {
            switch connectionState {
            case .connecting, .reconnecting: return true
            default: return false
            }
        }()
        let offlineUnloaded = tab.sessionId != nil && session?.historyLoaded != true && !model.isConnected(tab.gatewayId) && !isConnecting
        let needsSkeleton = ChatScrollState.needsSkeleton(
            hasSessionId: tab.sessionId != nil,
            historyLoaded: session?.historyLoaded == true,
            hasEntries: !items.isEmpty,
            loadFailed: loadFailed,
            offlineUnloaded: offlineUnloaded
        )
        let revealReady = (settled || !needsSkeleton) ? revealRow : nil

        return ScrollView {
                thread(tab, session: session, items: items, layouts: layouts, secure: secure,
                       trailingGroupId: trailingGroupId, liveShown: liveShown, toolsRunning: toolsRunning)
                .padding(.horizontal, 16)
                .padding(.vertical, 14)
            }
            .opacity((settled || !needsSkeleton) ? 1 : 0)
            .background(AppTheme.window)
            .overlay {
                if !settled && needsSkeleton { ChatSkeleton().allowsHitTesting(false) }
            }
            .overlay(alignment: .top) {
                if historyView == .loadingNew {
                    IndeterminateTopBar()
                }
            }
            // Floating at the top of the thread, so nothing in it moves (README §2).
            .overlay(alignment: .top) {
                VStack(spacing: 6) {
                    reconnectingPill(tab)
                    historyNotice(tab, historyView)
                    OtherChatsPill(current: tab.ref)
                }
                .padding(.top, 10)
            }
            // A tap in the chat puts the keyboard away, so the messages can be read, selected and
            // copied. Simultaneous: links, buttons and text selection still get the touch.
            .simultaneousGesture(TapGesture().onEnded { Self.hideKeyboard() })
            .scrollPosition($position)
            .defaultScrollAnchor(.bottom, for: .initialOffset)
            .scrollDismissesKeyboard(.interactively)
            .onScrollPhaseChange { _, phase in
                let isUserScrolling = phase == .tracking || phase == .interacting || phase == .decelerating
                scroll.state.scrollPhaseChanged(isUserScrolling: isUserScrolling)
                if isUserScrolling, pendingReveal != nil {
                    toastStore.reveal = nil
                    scroll.state.finishPromptReveal(atBottom: false)
                }
            }
            .onScrollGeometryChange(for: CGFloat.self) { geometry in
                // How far the content runs past the bottom of what shows. `containerSize` leaves out
                // the bars on top and below (the insets); the offset counts from under the top one.
                geometry.contentSize.height - (geometry.contentOffset.y + geometry.contentInsets.top + geometry.containerSize.height)
            } action: { _, distance in
                if scroll.state.updateBottomDistance(distance) {
                    syncScrollOutputs()
                }
            }
            .onScrollGeometryChange(for: CGSize.self) { geometry in
                CGSize(width: geometry.containerSize.height, height: geometry.contentSize.height)
            } action: { _, size in
                let target = scroll.state.updateScrollGeometry(
                    viewportHeight: size.width,
                    contentHeight: size.height,
                    settled: (settled || !needsSkeleton) && pendingReveal == nil
                )
                applyFollowTarget(target)
            }
            // SwiftUI seeds the old value on entry, including when reopening a running chat.
            .onChange(of: session?.lastLocalPromptId) { previous, current in
                let target = scroll.state.localPromptChanged(from: previous, to: current)
                syncScrollOutputs()
                applyFollowTarget(target)
            }
            // A row added at the end (not text growing in one, not older rows above): a reader who
            // scrolled up stays where they are and the button says "New messages" (rule R5).
            .onChange(of: items.last?.id) { old, new in
                guard old != nil, new != old else { return }
                if scroll.state.rowsAdded() { syncScrollOutputs() }
            }
            // Only show the skeleton while uncached history is loading. Once ready, show immediately
            // and ensure the scroll view starts at the bottom.
            .task(id: needsSkeleton) {
                if needsSkeleton {
                    guard !settled else { return }
                    try? await Task.sleep(for: .seconds(3))
                    if !Task.isCancelled, !settled {
                        withAnimation(Motion.reduced(reduceMotion, .easeOut(duration: 0.18))) { settled = true }
                    }
                    return
                }
                settled = true
                if !items.isEmpty, scroll.state.follows, pendingReveal == nil {
                    await Task.yield()
                    if !Task.isCancelled, scroll.state.follows, pendingReveal == nil {
                        position.scrollTo(edge: .bottom)
                    }
                }
            }
            .onChange(of: pendingReveal != nil, initial: true) { _, hasReveal in
                if hasReveal { scroll.state.beginPromptReveal() }
            }
            .task(id: revealReady) {
                guard let row = revealReady else { return }
                scroll.state.beginPromptReveal()
                await Task.yield()
                guard !Task.isCancelled else { return }
                if visiblePrompts.contains(row) {
                    consumeReveal(row, items: items, secure: secure)
                    return
                }
                withAnimation(reduceMotion ? nil : Motion.spring) {
                    position.scrollTo(id: row, anchor: .center)
                }
                // Retry once if the lazy stack was still laying out its scroll target layout.
                try? await Task.sleep(for: .milliseconds(150))
                guard !Task.isCancelled, !visiblePrompts.contains(row) else { return }
                position.scrollTo(id: row, anchor: .center)
            }
            .onChange(of: visiblePrompts) { _, visible in
                guard let row = revealReady, visible.contains(row) else { return }
                consumeReveal(row, items: items, secure: secure)
            }
            .onChange(of: revealGone, initial: true) { _, gone in
                // Settled before its chat showed: nothing to bring back.
                if gone {
                    toastStore.reveal = nil
                    scroll.state.finishPromptReveal(atBottom: true)
                }
            }
            .safeAreaInset(edge: .top, spacing: 0) {
                connectionBanner(tab)
            }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            bottomStack(tab, session: session, promptDot: promptDot)
        }
        .navigationTitle(title(tab))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(.hidden, for: .tabBar)
        .toolbar {
            ToolbarItem(placement: .principal) {
                let isDraftTab = tab.sessionId == nil || model.draftPhases[tab.id] != nil
                let headerTitle: String = {
                    if let proj = tab.projectLabel?.trimmingCharacters(in: .whitespacesAndNewlines), !proj.isEmpty {
                        return "\(proj) › \(title(tab))"
                    }
                    return title(tab)
                }()
                let headerStatus: String? = isDraftTab
                    ? draftHeaderSubtitle(
                        phase: model.draftPhases[tab.id] ?? .draft,
                        projectLabel: tab.projectLabel,
                        botLabel: model.botDisplayName(owner)
                    )
                    : waiting
                        ? "Needs you"
                        : ChatHeaderStatus.line(
                            busy: running, model: session?.info.model, effort: nil,
                            runningTools: 0, elapsed: 0, platform: .phone, includeEffort: false
                        )
                ChatHeaderTitle(
                    title: headerTitle,
                    running: running,
                    waiting: waiting && !isDraftTab,
                    status: headerStatus,
                    bot: owner,
                    botStatus: BotRowStatus(working: (running && !waiting) || draftGlance, needsYou: waiting, error: error)
                )
            }
            ToolbarItem(placement: .topBarTrailing) {
                Button {
                    if let id = model.startChat(gatewayId: tab.gatewayId, profile: tab.profile, from: tab),
                       id != tab.id { showChat?(id) }
                } label: {
                    Image(systemName: "plus").frame(width: 30, height: 30)
                        .background(AppTheme.surfaceAlt, in: Circle())
                }
                .accessibilityLabel(owner.isDefault ? "New chat" : "New chat with \(model.botDisplayName(owner))")
                .disabled(!model.canStartNewChat(from: tab))
            }
            if let target = target(tab) {
                ToolbarItem(placement: .primaryAction) {
                    Menu {
                        Section {
                            Button("Workspace", systemImage: "folder") { pushRoute?(.workspace(tab.id)) }
                            Toggle(isOn: showReasoningBinding(target.ref)) {
                                Label("Show Reasoning", systemImage: "brain")
                            }
                            .disabled(!model.isConnected(tab.gatewayId) || model.chatShowsReasoning[target.ref] == nil)
                        }
                        PaletteMenuItem()
                        SessionMenuItems(target: target, archived: isArchived(target.ref))
                    } label: {
                        Label("Chat Actions", systemImage: "ellipsis")
                    }
                }
            }
        }
        .sheet(isPresented: $showingProcesses) {
            if let ref = tab.ref {
                ProcessesSheet(ref: ref) {
                    model.showWorkspacePane(.activity)
                    pushRoute?(.workspace(tab.id))
                }
            }
        }
        .environment(\.chatTarget, target(tab))
        .environment(\.messageActions, messageActions(tab))
        .environment(\.openProcesses, { if model.opensSheetsNow { showingProcesses = true } })
        .environment(\.chatBotAttribution, ChatBotAttribution(bot: owner, waiting: waiting, error: error))
        .onChange(of: showingProcesses, initial: true) { _, open in
            toastStore.setLocalSheetOpen(open, for: tabId)
        }
        .onAppear { model.select(tabId) }
        .onDisappear {
            toastStore.setLocalSheetOpen(false, for: tabId)
            if let ref = tab.ref, toastStore.reveal?.ref == ref {
                toastStore.reveal = nil
            }
            model.leaveDraft(tabId)
        }
        .task(id: model.draftJustPromoted.contains(tabId)) {
            guard model.draftJustPromoted.contains(tabId) else { return }
            if reduceMotion {
                model.draftJustPromoted.remove(tabId)
                return
            }
            draftGlance = true
            try? await Task.sleep(for: .milliseconds(600))
            draftGlance = false
            model.draftJustPromoted.remove(tabId)
        }
        // The chat's own "Show reasoning" for its menu (rule R14).
        .task(id: tab.ref) {
            guard let ref = tab.ref, !tab.isBotPlaceholder else { return }
            await model.loadShowReasoning(ref)
        }
        // What the chat left running, read again while some of it runs (the row over the composer).
        .task(id: tab.ref) {
            guard let ref = tab.ref, !tab.isBotPlaceholder else { return }
            await model.pollBackgroundProcesses(ref)
        }
    }

    /// The thread (README §1): earlier messages, the empty chat, every row in its place, the waiting
    /// sudo / secret cards, and the live reply.
    private func thread(
        _ tab: HermesAppModel.ChatTab,
        session: SessionBox?,
        items: [TimelineItem],
        layouts: [ChatRowLayout],
        secure: [SecureInputRequest],
        trailingGroupId: String?,
        liveShown: Bool,
        toolsRunning: Bool
    ) -> some View {
        let running = session?.isRunning == true
        let trailingLeads = ChatThreadLayout.trailingRowLeadsTurn(items)
        return LazyVStack(alignment: .leading, spacing: 0) {
            if let session, session.olderCursor != nil {
                Button("Show Earlier Messages") { Task { await model.loadOlderMessages(session.ref) } }
                    .font(AppFont.callout)
                    .foregroundStyle(AppTheme.text)
                    .frame(maxWidth: .infinity)
                    .padding(.bottom, 8)
            }
            if items.isEmpty, !running, secure.isEmpty {
                emptyChat(tab, session: session)
            }
            ForEach(Array(items.enumerated()), id: \.element.id) { index, item in
                ThreadRow(layout: layouts[index]) {
                    switch item {
                    case .entry(let entry):
                        TimelineEntryView(entry: entry, chatSettled: settled, layout: layouts[index])
                    case .toolGroup(let group):
                        let trailing = group.id == trailingGroupId
                        ToolGroupCard(group: group, trailingStatusLine: trailing ? session?.statusLine : nil, turnIsRunning: trailing, chatSettled: settled)
                    }
                }
                .id(item.id)
                .modifier(PromptVisibility(id: item.id, tracks: item.isPendingPrompt, visible: $visiblePrompts))
            }
            // Sudo / secret prompts the turn waits on: their cards close the thread.
            ForEach(Array(secure.enumerated()), id: \.element.id) { index, request in
                ThreadRow(layout: ChatThreadLayout.trailingRow(leads: trailingLeads && index == 0, first: items.isEmpty && index == 0, live: running)) {
                    SecurePromptCard(request: request)
                }
                .id(request.id)
                .modifier(PromptVisibility(id: request.id, tracks: true, visible: $visiblePrompts))
            }
            if let session, liveShown {
                let leads = trailingLeads && secure.isEmpty
                if session.hasStreamingContent || (leads && !toolsRunning) {
                    ThreadRow(layout: ChatThreadLayout.trailingRow(leads: leads, first: items.isEmpty && secure.isEmpty, live: true),
                              loading: session.hasStreamingContent ? nil : session) {
                        LiveReplyRow(session: session, chatSettled: settled)
                    }
                }
            }
        }
        .scrollTargetLayout()
    }

    /// Over the composer, top to bottom (README §2): the processes row, requests this app cannot
    /// answer, the to-dos, the queue, then the composer (or the closed chat's note).
    @ViewBuilder
    private func bottomStack(
        _ tab: HermesAppModel.ChatTab,
        session: SessionBox?,
        promptDot: Bool
    ) -> some View {
        let hasNotice = session?.unansweredRequests.isEmpty == false
            || model.shareFailures[tab.id] != nil || model.isShareLanded(for: tab.id)
            || model.voiceBannerMessage(for: tab.id) != nil || model.draftPhases[tab.id] != nil
        let isClosed = tab.ref.map(model.isEndedMessagingSession) == true
        let overlayAboveBar = hasNotice || isClosed
        VStack(spacing: 0) {
            if let ref = tab.ref {
                ProcessesRow(ref: ref) {
                    guard model.opensSheetsNow else { return }
                    showingProcesses = true
                }
            }
            if let session, !session.unansweredRequests.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(session.unansweredRequests) { request in
                        Label(request.message, systemImage: "hourglass").font(AppFont.caption).foregroundStyle(AppTheme.muted)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.top, 8)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            if let session, !session.todos.isEmpty {
                TodoPanel(todos: session.todos)
                    .padding(.horizontal, 12)
                    .padding(.top, 8)
            }
            if let session, !session.queued.isEmpty {
                QueuePanel(ref: session.ref, pending: session.queued)
                    .padding(.horizontal, 12)
                    .padding(.top, 8)
            }
            if let ref = tab.ref, model.isEndedMessagingSession(ref) {
                HStack(spacing: 8) {
                    Image(systemName: "lock.fill")
                        .foregroundStyle(AppTheme.muted)
                        .accessibilityHidden(true)
                    Text("This \(model.messagingPlatform(for: ref) ?? "messaging") chat is closed.")
                        .font(AppFont.footnote)
                        .foregroundStyle(AppTheme.muted)
                }
                .frame(maxWidth: .infinity)
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
            } else {
                if let failures = model.shareFailures[tab.id] {
                    HStack(alignment: .top) {
                        let rows = VStack(alignment: .leading) {
                            ForEach(failures.indices, id: \.self) { index in
                                Label(failures[index], systemImage: "exclamationmark.triangle")
                            }
                        }
                        ViewThatFits(in: .vertical) {
                            rows.fixedSize(horizontal: false, vertical: true)
                            ScrollView { rows }
                        }
                        .frame(maxHeight: 80)
                        Button("Dismiss") { model.shareFailures[tab.id] = nil }
                    }
                    .font(AppFont.caption)
                    .foregroundStyle(.red)
                    .padding(.horizontal, 12)
                }
                if model.isShareLanded(for: tab.id) {
                    Text(shareLandedNotice())
                        .font(AppFont.caption)
                        .foregroundStyle(AppTheme.muted)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 4)
                        .background(AppTheme.surface, in: Capsule())
                        .padding(.top, 6)
                }
                if tab.sessionId == nil || model.draftPhases[tab.id] != nil {
                    let phase = model.draftPhases[tab.id] ?? .draft
                    let attCount = UInt32((model.attachments[tab.id] ?? []).count)
                    if let notice = draftComposerNotice(
                        phase: phase,
                        online: model.isConnected(tab.gatewayId),
                        attachmentCount: attCount
                    ) {
                        let isFailed: Bool = {
                            if case .failed = phase { return true }
                            return false
                        }()
                        Button {
                            if isFailed {
                                Task { _ = await model.submit(model.draft(for: tab.id), in: tab.id) }
                            }
                        } label: {
                            Text(notice)
                                .font(AppFont.caption)
                                .foregroundStyle(isFailed ? Color.red : AppTheme.muted)
                                .padding(.horizontal, 12)
                                .padding(.vertical, 4)
                                .background(
                                    isFailed ? Color.red.opacity(0.12) : AppTheme.surface,
                                    in: Capsule()
                                )
                        }
                        .buttonStyle(.plain)
                        .disabled(!isFailed)
                        .padding(.top, 6)
                    }
                }
                ComposerBar(tab: tab) {
                    if !overlayAboveBar { latestButton(session, promptDot: promptDot) }
                }
            }
        }
        // The mockup's bar: WINDOW at 86 % over a blur.
        .background(AppTheme.bar)
        .background(.ultraThinMaterial)
        .overlay(alignment: .top) {
            if overlayAboveBar {
                latestButton(session, promptDot: promptDot).alignmentGuide(.top) { $0[.bottom] }
            }
        }
    }

    private func latestButton(_ session: SessionBox?, promptDot: Bool) -> some View {
        ZStack(alignment: .bottom) {
            if !nearBottom, let session, !session.groupedItems.isEmpty || session.hasStreamingContent {
                ScrollToLatestButton(newMessages: unseenRows, promptWaiting: promptDot) {
                    let target = scroll.state.scrollToBottomRequested()
                    syncScrollOutputs()
                    // Reduce Motion: the chat jumps there.
                    withAnimation(reduceMotion ? nil : Motion.spring) {
                        applyScrollTarget(target)
                    }
                }
                .transition(reduceMotion ? AnyTransition.opacity : AnyTransition.opacity.combined(with: .offset(y: 44)))
            }
        }
        .frame(height: 44, alignment: .bottom)
        .padding([.top, .horizontal], 24)
        .clipped()
        .animation(Motion.reduced(reduceMotion, Motion.spring), value: nearBottom)
        .animation(Motion.reduced(reduceMotion, Motion.spring), value: unseenRows)
    }

    private func showReasoningBinding(_ ref: SessionRef) -> Binding<Bool> {
        Binding(
            get: { model.chatShowsReasoning[ref] ?? false },
            set: { shown in Task { await model.setShowReasoning(ref, shown: shown) } }
        )
    }

    private func syncScrollOutputs() {
        if nearBottom != scroll.state.nearBottom {
            nearBottom = scroll.state.nearBottom
        }
        if unseenRows != scroll.state.unseenRows {
            unseenRows = scroll.state.unseenRows
        }
    }

    private func consumeReveal(_ row: String, items: [TimelineItem], secure: [SecureInputRequest]) {
        guard toastStore.reveal?.rowId == row else { return }
        toastStore.reveal = nil
        let isLast = secure.last?.id == row || (secure.isEmpty && items.last?.id == row)
        scroll.state.finishPromptReveal(atBottom: isLast && scroll.state.nearBottom)
    }

    private func applyFollowTarget(_ target: ChatScrollState.AutoScrollTarget) {
        guard target != .none else { return }
        var transaction = Transaction(animation: nil)
        transaction.disablesAnimations = true
        withTransaction(transaction) { applyScrollTarget(target) }
    }

    private func applyScrollTarget(_ target: ChatScrollState.AutoScrollTarget) {
        switch target {
        case .none:
            break
        case .bottom:
            position.scrollTo(edge: .bottom)
        }
    }

    static func hideKeyboard() {
        UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
    }

    /// Opened from Archived Chats: its menu restores it instead of archiving it.
    private func isArchived(_ ref: SessionRef) -> Bool {
        model.archivedChats.contains { scope, state in
            scope.gatewayId == ref.gatewayId && state.value?.contains { $0.sessionId == ref.sessionId } == true
        }
    }

    private func target(_ tab: HermesAppModel.ChatTab) -> SessionTarget? {
        // A bot's placeholder has no chat to act on yet (§3o.B round 2).
        guard !tab.isBotPlaceholder else { return nil }
        return tab.ref.map { model.target($0, profile: tab.profile, title: title(tab)) }
    }

    /// Copy always; Rewind and Branch from a message the gateway stored (a row id), Retry under the
    /// newest reply, while the chat is idle and connected (rule R7). A streamed message gets its
    /// row id when the chat is reloaded.
    private func messageActions(_ tab: HermesAppModel.ChatTab) -> MessageActions? {
        guard let target = target(tab), let ref = tab.ref else { return nil }
        return MessageActions(
            target: target,
            idle: model.chatIsIdle(ref),
            connected: model.isConnected(tab.gatewayId),
            rewind: { message in
                guard let rowId = message.rowId else { return }
                model.requestConfirmation(.rewind(target, rowId: rowId, preview: String(message.text.prefix(60))))
            },
            branch: { message in
                guard let rowId = message.rowId else { return }
                Task {
                    await model.branch(target, throughRowId: rowId)
                    // The branch opens as a new tab: show it over this chat.
                    if let branch = model.selectedTabId, branch != tabId { showChat?(branch) }
                }
            },
            // The existing `/retry`: undo the last turn and send its message again.
            retry: { Task { await model.retry(target, in: tabId) } },
            switchModel: { model.modelPickerRequest = tabId }
        )
    }

    private func title(_ tab: HermesAppModel.ChatTab) -> String {
        guard let ref = tab.ref else { return "New Chat" }
        if tab.isBotPlaceholder { return HermesAppModel.botChatTitle }
        return model.title(for: ref, fallback: nil)
    }

    @ViewBuilder
    private func emptyChat(_ tab: HermesAppModel.ChatTab, session: SessionBox?) -> some View {
        // A bot's placeholder has no session; its failure shows here too (§3o.B round 2).
        if let ref = tab.ref, session != nil || tab.isBotPlaceholder, let error = model.historyView(for: tab).failure {
            ContentUnavailableView {
                Label("Could Not Open Chat", systemImage: "exclamationmark.triangle")
            } description: {
                Text(error)
            } actions: {
                Button("Retry") {
                    Task { await model.retryHistory(ref) }
                }
                .buttonStyle(.monoProminent)
            }
        } else if tab.sessionId != nil, session?.historyLoaded != true, !model.isNetworkOnline {
            ContentUnavailableView {
                Label("No Internet Connection", systemImage: "wifi.slash")
            } description: {
                Text("Check your internet connection to load messages.")
            }
        } else if tab.sessionId != nil, session?.historyLoaded != true, !model.isConnected(tab.gatewayId), !isConnectingState(model.state(for: tab.gatewayId)) {
            let needsSignIn = model.isGatewaySignedOutPassword(tab.gatewayId)
            if case .failed(let message) = model.state(for: tab.gatewayId) {
                ContentUnavailableView {
                    Label(needsSignIn ? "Sign In Required" : "Connection Failed", systemImage: "bolt.horizontal.circle.fill")
                } description: {
                    Text(message)
                } actions: {
                    Button(needsSignIn ? "Sign in" : "Reconnect") {
                        connectOrSignIn(tab.gatewayId, signIn: needsSignIn)
                    }
                    .buttonStyle(.monoProminent)
                }
            } else {
                ContentUnavailableView {
                    Label(needsSignIn ? "Signed Out" : "Disconnected", systemImage: "bolt.horizontal.circle")
                } description: {
                    Text("\(needsSignIn ? "Sign in" : "Connect") to \(model.gateway(tab.gatewayId)?.name ?? "this gateway") to load messages.")
                } actions: {
                    Button(needsSignIn ? "Sign in" : "Connect") {
                        connectOrSignIn(tab.gatewayId, signIn: needsSignIn)
                    }
                    .buttonStyle(.monoProminent)
                }
            }
        } else if tab.sessionId != nil, session?.historyLoaded != true {
            // While connecting or loading (after the 3 s skeleton fallback or Retry), show progress.
            ProgressView("Loading messages…")
                .frame(maxWidth: .infinity, minHeight: 240)
        } else if let bot = tab.ref.flatMap({ model.botForChat($0) }) {
            BotChatEmptyView(bot: bot)
        } else if !tab.profile.isEmpty && tab.profile != "default" {
            let owner = model.chatOwner(gatewayId: tab.gatewayId, profile: tab.profile)
            VStack(spacing: 10) {
                BotAvatar(bot: owner, size: 64)
                Text("New chat with \(model.botDisplayName(owner))").font(AppFont.headline)
                Text("Fresh context. Memory, skills and routines are shared with \(model.botDisplayName(owner))’s other chats.")
                    .foregroundStyle(AppTheme.muted).multilineTextAlignment(.center)
            }.padding()
        } else {
            EmptyChatGreeting(
                name: model.gateway(tab.gatewayId)?.operatorName ?? "",
                profile: tab.sessionId == nil ? tab.profile : nil,
                gateway: model.gateway(tab.gatewayId)
            )
        }
    }

    private func isConnectingState(_ state: HermesAppModel.ConnectionState) -> Bool {
        switch state {
        case .connecting, .reconnecting: true
        default: false
        }
    }

    /// The banner under the header (README §2 Notices and banners): SIDEBAR with a BORDER line
    /// under it, 13 pt words, a glyph and the action in TEXT SemiBold; DANGER only for Failed.
    /// Reconnecting quietly is a pill over the thread instead (`reconnectingPill`).
    private func connectionBanner(_ tab: HermesAppModel.ChatTab) -> some View {
        let isRunning = tab.ref.flatMap { model.sessionBox(for: $0) }?.isRunning == true
        let transport = model.gateway(tab.gatewayId)?.displayTransportHint ?? .none
        return DebouncedConnectionView(gatewayId: tab.gatewayId, isRunning: isRunning, transport: transport) { banner in
            switch banner.level {
            case .hidden, .quiet:
                EmptyView()
            case .paused:
                ConnectionBannerRow(title: banner.title, actionTitle: banner.actionTitle ?? "Resume", action: {
                    model.toggleGatewayPaused(id: tab.gatewayId, paused: false)
                }) {
                    Image(systemName: banner.systemImage ?? "pause.circle").foregroundStyle(AppTheme.muted)
                }
            case .offline:
                ConnectionBannerRow(title: banner.title) {
                    Image(systemName: banner.systemImage ?? "wifi.slash").foregroundStyle(AppTheme.muted)
                }
            case .disconnected:
                ConnectionBannerRow(title: banner.title, actionTitle: banner.actionTitle ?? "Connect", action: {
                    connectOrSignIn(tab.gatewayId, signIn: banner.requiresSignIn)
                }) {
                    Image(systemName: banner.systemImage ?? "bolt.horizontal.circle").foregroundStyle(AppTheme.muted)
                }
            case .escalated:
                ConnectionBannerRow(title: banner.title, detail: banner.detail) {
                    BusyRing(size: 14)
                }
            case .failed:
                ConnectionBannerRow(title: banner.title, failed: true, actionTitle: banner.actionTitle ?? "Reconnect", action: {
                    connectOrSignIn(tab.gatewayId, signIn: banner.requiresSignIn)
                }) {
                    Image(systemName: banner.systemImage ?? "bolt.horizontal.circle.fill").foregroundStyle(AppTheme.danger)
                }
            }
        }
    }

    private func connectOrSignIn(_ gatewayId: String, signIn: Bool) {
        if signIn { model.presentGatewayEditor(.edit(gatewayId: gatewayId), inWindow: window) }
        else { Task { await model.connect(gatewayId: gatewayId, interactive: true) } }
    }

    /// §3o.B: why the rows on screen are older than the chat and Send waits, or that they could
    /// not be brought up to date, with Retry.
    @ViewBuilder
    private func historyNotice(_ tab: HermesAppModel.ChatTab, _ view: ChatHistoryView) -> some View {
        switch view {
        case .loadingNew:
            FloatingPill {
                BusyRing(size: 12)
                Text(ChatHistoryView.loadingNewText)
            }
            .accessibilityElement(children: .combine)
            .transition(.opacity)
        case .loadNewFailed(let error):
            if let ref = tab.ref {
                FloatingPill {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(ChatHistoryView.loadNewFailedText)
                        Text(error)
                            .foregroundStyle(AppTheme.muted)
                            .lineLimit(2)
                    }
                    Button("Retry") { Task { await model.retryHistory(ref) } }
                        .font(AppFont.ui(.caption, .semibold))
                        .foregroundStyle(AppTheme.text)
                        .disabled(!model.isConnected(tab.gatewayId))
                }
                .padding(.horizontal, 16)
                .transition(.opacity)
            }
        default:
            EmptyView()
        }
    }

    /// Reconnecting quietly (README §2): a floating pill at the top of the thread, SURFACE_ALT in a
    /// BORDER frame with a small ring and the words, so nothing in the thread moves.
    private func reconnectingPill(_ tab: HermesAppModel.ChatTab) -> some View {
        let isRunning = tab.ref.flatMap { model.sessionBox(for: $0) }?.isRunning == true
        return DebouncedConnectionView(gatewayId: tab.gatewayId, isRunning: isRunning, transport: .none) { banner in
            if banner.level == .quiet {
                FloatingPill {
                    BusyRing(size: 12)
                    Text(banner.title)
                }
                .transition(.opacity)
            }
        }
    }
}

/// A row's visibility on screen, for the scroll arrow's dot: only the cards of waiting prompts
/// report it.
private struct PromptVisibility: ViewModifier {
    let id: String
    let tracks: Bool
    @Binding var visible: Set<String>

    func body(content: Content) -> some View {
        if tracks {
            content.onScrollVisibilityChange(threshold: 0.3) { shown in
                if shown {
                    _ = visible.insert(id)
                } else {
                    _ = visible.remove(id)
                }
            }
        } else {
            content
        }
    }
}

/// The scroll button (README §2 Scroll): a 36 circle on SURFACE_ALT in a BORDER frame with a soft
/// shadow and the arrow in TEXT; when rows arrived while the reader was away, a "New messages"
/// pill, 34 high, the arrow and the words in caption SemiBold. One of the chat's own prompts out of
/// view adds an amber dot.
private struct ScrollToLatestButton: View {
    let newMessages: Bool
    var promptWaiting = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Group {
                if newMessages {
                    HStack(spacing: 6) {
                        Image(systemName: "arrow.down")
                            .font(AppFont.symbol(.caption, .semibold))
                        Text(ChatWords.newMessages)
                            .font(AppFont.ui(.caption, .semibold))
                    }
                    .padding(.leading, 11)
                    .padding(.trailing, 14)
                    .frame(height: 34)
                    .background(AppTheme.surfaceAlt, in: Capsule())
                    .overlay(Capsule().strokeBorder(AppTheme.border, lineWidth: 1))
                } else {
                    Image(systemName: "arrow.down")
                        .font(AppFont.symbol(.callout, .semibold))
                        .frame(width: 36, height: 36)
                        .background(AppTheme.surfaceAlt, in: Circle())
                        .overlay(Circle().strokeBorder(AppTheme.border, lineWidth: 1))
                }
            }
            .foregroundStyle(AppTheme.text)
            .overlay(alignment: .topTrailing) {
                if promptWaiting {
                    Circle()
                        .fill(AppTheme.warning)
                        .frame(width: 10, height: 10)
                        .overlay(Circle().strokeBorder(AppTheme.surfaceAlt, lineWidth: 2))
                        .offset(x: 2, y: -2)
                        .accessibilityHidden(true)
                }
            }
            .shadow(color: .black.opacity(0.22), radius: 8, y: 6)
            .frame(minWidth: 44, minHeight: 44, alignment: .bottom)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel((newMessages ? ChatWords.newMessages : "Scroll to the newest message")
            + (promptWaiting ? ". A request is waiting" : ""))
    }
}

/// A banner row under the header.
private struct ConnectionBannerRow<Glyph: View>: View {
    let title: String
    var detail: String?
    var failed = false
    var actionTitle: String?
    var action: (() -> Void)?
    @ViewBuilder let glyph: () -> Glyph

    var body: some View {
        HStack(spacing: 10) {
            glyph()
                .font(AppFont.symbol(.footnote))
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(AppFont.footnote)
                    .foregroundStyle(failed ? AppTheme.text : AppTheme.muted)
                    .lineLimit(3)
                if let detail {
                    Text(detail)
                        .font(AppFont.caption)
                        .foregroundStyle(AppTheme.muted)
                        .lineLimit(2)
                }
            }
            Spacer(minLength: 0)
            if let actionTitle, let action {
                Button(actionTitle, action: action)
                    .font(AppFont.ui(.footnote, .semibold))
                    .foregroundStyle(AppTheme.text)
                    .buttonStyle(.plain)
                    .frame(minHeight: 32)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity)
        .background(AppTheme.sidebar)
        .overlay(alignment: .bottom) {
            Rectangle().fill(AppTheme.border).frame(height: 1)
        }
    }
}

/// A pill floating over the top of the thread (README §2): SURFACE_ALT in a BORDER frame with a
/// soft shadow, caption words.
private struct FloatingPill<Content: View>: View {
    @ViewBuilder let content: () -> Content

    var body: some View {
        HStack(spacing: 8) {
            content()
        }
        .font(AppFont.caption)
        .foregroundStyle(AppTheme.text)
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(AppTheme.surfaceAlt, in: Capsule())
        .overlay(Capsule().strokeBorder(AppTheme.border, lineWidth: 1))
        .shadow(color: .black.opacity(0.18), radius: 7, y: 4)
    }
}

/// The other open chats at work (README §2: the same pill as reconnecting, Android's): a ring and
/// "2 other chats running", a TEXT dot when one waits on the owner. A tap lists them; a pick opens
/// that chat.
private struct OtherChatsPill: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.showChat) private var showChat
    let current: SessionRef?

    var body: some View {
        let others = model.chatsAtWork(besides: current)
        if let summary = others.summary {
            Menu {
                ForEach(others.chats) { chat in
                    Button {
                        showChat?(chat.tabId)
                    } label: {
                        Label(chat.title, systemImage: chat.waiting ? "hand.raised" : "circle.dotted")
                    }
                }
            } label: {
                FloatingPill {
                    if others.chats.contains(where: { !$0.waiting }) {
                        BusyRing(size: 12)
                    }
                    if others.chats.contains(where: \.waiting) {
                        Circle()
                            .fill(AppTheme.text)
                            .frame(width: 7, height: 7)
                            .accessibilityHidden(true)
                    }
                    Text(summary)
                        .lineLimit(1)
                }
            }
            .accessibilityLabel(summary)
            .accessibilityHint("Lists the chats")
        }
    }
}

/// What this chat left running in the background, over the message box (README §2 Over the
/// composer, Processes row): a card r16 with a pulsing dot, "1 process running" (rule R10), the
/// first one's program and time in whole seconds, and a chevron; a tap opens the sheet.
private struct ProcessesRow: View {
    @Environment(HermesAppModel.self) private var model
    let ref: SessionRef
    let open: () -> Void

    var body: some View {
        let activity = model.backgroundActivity(ref)
        if let summary = activity.summary {
            Button(action: open) {
                HStack(spacing: 10) {
                    PulsingDot()
                    Text(summary)
                        .font(AppFont.subheadline)
                        .foregroundStyle(AppTheme.text)
                        .lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    TimelineView(.periodic(from: .now, by: 1)) { context in
                        Text(activity.lead(now: context.date) ?? "")
                            .font(AppFont.mono(.caption))
                            .foregroundStyle(AppTheme.muted)
                            .lineLimit(1)
                            .monospacedDigit()
                    }
                    DisclosureChevron(open: false)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 9)
                .frame(minHeight: 42)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .monoCard(radius: ShapeTokens.workRowRadius)
            .padding(.horizontal, 12)
            .padding(.top, 8)
            .accessibilityHint("Shows what runs in the background")
        }
    }
}

/// "Agents & processes" (README §2 Over the composer): a sheet with one row per process (`$`, its
/// command, "Running · 2m 10s", Stop in DANGER) and per agent (a small ring, its goal and current
/// tool, Stop), then Open in Workspace and Stop all.
private struct ProcessesSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let ref: SessionRef
    let openWorkspace: () -> Void

    var body: some View {
        let activity = model.backgroundActivity(ref)
        let target = model.railTarget(for: ref)
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    VStack(spacing: 0) {
                        if activity.isEmpty {
                            Text("Nothing runs in the background.")
                                .font(AppFont.subheadline)
                                .foregroundStyle(AppTheme.muted)
                                .frame(maxWidth: .infinity, minHeight: 52, alignment: .leading)
                                .padding(.horizontal, 12)
                        }
                        ForEach(Array(activity.processes.enumerated()), id: \.element.processId) { index, process in
                            if index > 0 { rule }
                            row(lead: { Text("$").font(AppFont.fixed(15, .bold, family: .mono)) }) {
                                Text(process.commandLine)
                                    .font(AppFont.mono(.footnote))
                                    .foregroundStyle(AppTheme.text)
                                    .lineLimit(1)
                                TimelineView(.periodic(from: .now, by: 1)) { context in
                                    Text("Running · \(ChatDuration.text(process.durationSeconds(now: context.date) ?? 0, style: .whole))")
                                        .font(AppFont.caption.monospacedDigit())
                                        .foregroundStyle(AppTheme.muted)
                                }
                            } stop: {
                                if let target { Task { await model.killProcess(target, processId: process.processId) } }
                            }
                        }
                        ForEach(Array(activity.subagents.enumerated()), id: \.element.id) { index, agent in
                            if index > 0 || !activity.processes.isEmpty { rule }
                            row(lead: { BusyRing(size: 14) }) {
                                Text(agent.goal)
                                    .font(AppFont.ui(.subheadline, .medium))
                                    .foregroundStyle(AppTheme.text)
                                    .lineLimit(1)
                                if let tool = agent.currentTool {
                                    Text(tool)
                                        .font(AppFont.caption)
                                        .foregroundStyle(AppTheme.muted)
                                        .lineLimit(1)
                                }
                            } stop: {
                                if let target { Task { await model.interruptSubagent(target, subagentId: agent.id) } }
                            }
                        }
                    }
                    .background(AppTheme.surfaceAlt, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                    HStack(spacing: 8) {
                        Button {
                            dismiss()
                            openWorkspace()
                        } label: {
                            Label("Open in Workspace", systemImage: "folder")
                        }
                        .buttonStyle(ChatCardButtonStyle(role: .secondary, fills: false))
                        Spacer(minLength: 0)
                        Button("Stop all") {
                            Task { await model.stopAllBackgroundWork(ref) }
                        }
                        .buttonStyle(ChatCardButtonStyle(role: .destructive, fills: false))
                        .disabled(activity.isEmpty)
                    }
                }
                .padding(16)
            }
            .background(AppTheme.surface)
            .navigationTitle("Agents & processes")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .presentationCornerRadius(30)
        .task {
            if let target { await model.refreshProcesses(target) }
        }
    }

    private var rule: some View {
        Rectangle().fill(AppTheme.border).frame(height: 1)
    }

    private func row<Lead: View, Words: View>(
        @ViewBuilder lead: () -> Lead,
        @ViewBuilder words: () -> Words,
        stop: @escaping () -> Void
    ) -> some View {
        HStack(spacing: 10) {
            lead()
                .foregroundStyle(AppTheme.text)
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 1) {
                words()
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Button("Stop", action: stop)
                .buttonStyle(ChatCardButtonStyle(role: .destructive, fills: false))
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 4)
        .frame(minHeight: 52)
    }
}

/// An empty chat (README §2, the approved `mono-*-empty`): "Good evening," and the owner's name,
/// "What should we look at?" in MUTED, then what the first message does. No suggestion cards.
private struct EmptyChatGreeting: View {
    let name: String
    /// A chat not started yet: the profile its first message starts it on.
    let profile: String?
    let gateway: GatewayConfig?

    var body: some View {
        let hour = Calendar.current.component(.hour, from: Date())
        let greeting = ChatWords.greeting(hour: hour)
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        VStack(alignment: .leading, spacing: 6) {
            Text(trimmed.isEmpty ? greeting : "\(greeting),\n\(trimmed)")
                .font(AppFont.ui(.largeTitle, .medium))
                .foregroundStyle(AppTheme.text)
            Text(ChatWords.emptyAsk)
                .font(AppFont.ui(.largeTitle, .medium))
                .foregroundStyle(AppTheme.muted)
            VStack(alignment: .leading, spacing: 4) {
                if let profile {
                    Text(ChatWords.firstMessage(profile: profile))
                        .font(AppFont.subheadline)
                        .foregroundStyle(AppTheme.muted)
                }
                if let gateway {
                    Label("\(gateway.name) · \(gateway.addressSummary)", systemImage: gateway.connectionSystemImage)
                        .font(AppFont.caption)
                        .foregroundStyle(AppTheme.muted)
                }
            }
            .padding(.top, 10)
        }
        .padding(.horizontal, 4)
        .frame(maxWidth: .infinity, alignment: .leading)
        // At the bottom of the thread, over the composer (the mockup's column ends there).
        .containerRelativeFrame(.vertical, alignment: .bottomLeading) { height, _ in height - 28 }
        .accessibilityElement(children: .combine)
    }
}

@MainActor
private final class ChatScrollController {
    var state = ChatScrollState()
}

/// The session owner remains in place when a turn starts or ends.
private struct ChatHeaderTitle: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let title: String
    let running: Bool
    var waiting = false
    let status: String?
    let bot: RosterBot
    var botStatus = BotRowStatus()

    var body: some View {
        VStack(spacing: 1) {
            HStack(spacing: 6) {
                BotAvatar(bot: bot, size: 22, status: botStatus)
                Text(title)
                    .font(AppFont.headline)
                    .foregroundStyle(AppTheme.text)
                    .lineLimit(1)
            }
            if let status {
                HStack(spacing: 5) {
                    StatusDot(running: running || waiting, warning: waiting)
                    Text(status)
                        .font(AppFont.caption)
                        .foregroundStyle(AppTheme.muted)
                        .lineLimit(1)
                }
                .transition(.opacity)
            }
        }
        // Reduce Motion: the line appears in place.
        .animation(reduceMotion ? nil : Motion.spring, value: status)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(title)
        .accessibilityValue(status ?? "")
        .accessibilityAddTraits(.isHeader)
    }
}


private extension SessionBox {
    var endsInError: Bool {
        guard case .notice(let notice)? = entries.last else { return false }
        return notice.kind == .error
    }
}
