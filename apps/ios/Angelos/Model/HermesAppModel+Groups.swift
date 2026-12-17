import Foundation
import HermesCore
#if canImport(UniformTypeIdentifiers)
import UniformTypeIdentifiers
#endif

/// A group chat this app shows: its home gateway and room id. Rooms are read under the gateway
/// socket's own home profile (`profile: nil`).
struct GroupRoomRef: Hashable, Sendable, Identifiable {
    let gatewayId: String
    let roomId: String
    var id: String { "\(gatewayId)::\(roomId)" }
}

/// One room in the Bots pane's list.
struct GroupRoomListing: Identifiable, Equatable, Sendable {
    let gatewayName: String
    let room: GroupRoom
    let ref: GroupRoomRef
    var id: String { ref.id }
}

/// "Replying to …": the message's thread, and the member it is addressed to.
struct GroupReply: Equatable, Sendable {
    let name: String
    let quote: String
    let thread: String?
    let handle: String?
}

/// What an open room's view shows (desktop `canonical-group-workspace.tsx`).
struct GroupRoomScreen: Equatable, Sendable {
    var hasOpened = false
    var state: GroupRoomState?
    var events: [GroupEvent] = []
    var readError: String?
    var error: String?
    var draft = ""
    var reply: GroupReply?
    var attachments: [GroupAttachment] = []
    var uploading = false
    /// The room's unconfirmed send: the composer is locked and Send reads Retry.
    var pending: GroupPendingSend?
    /// `pending` was found on open (it needs an explicit Retry).
    var restoredPending = false
    /// The composer holds a send the core handed back (it never posted); the core keeps it so a
    /// relaunch restores it, until the words, files, or reply are changed (`groupDropSendIfMatching`).
    var handedBackEventId: String?
    var handedBack: Bool { handedBackEventId != nil }
    var sendHint: String?
    var busy = false
    var stopping = false
    var stopNotice = false
    var detailsOpen = false
    /// The room-details form's draft, so closing the details keeps unsaved edits.
    var details: GroupDetailsDraft?
    /// Peer member id → why it has not joined (this run only).
    var unjoined: [String: String] = [:]
    var rejoining: Set<String> = []

    /// The details form has unsaved edits (Done / the pane's toggle ask before dropping them).
    var detailsEdited: Bool { details?.edited == true }

    var driver: GroupDriverStatus? { state?.driver }
    var members: [GroupMember] { state?.room.members ?? [] }
    var working: Bool { driver?.working == true }

    func member(_ id: String?) -> GroupMember? {
        guard let id else { return nil }
        return members.first { $0.memberId == id }
    }

    /// The composer accepts typing (no send in flight, no unconfirmed send).
    var composerLocked: Bool { busy || pending != nil }

    var canSend: Bool {
        !busy && !stopping && !uploading && driver != nil
            && (pending != nil || !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty)
    }
}

/// The group chats the model keeps.
struct GroupsState {
    var rooms: [String: LoadState<[GroupRoom]>] = [:]
    var caps: [String: GroupCapabilities] = [:]
    /// The room shown in the main area instead of the selected tab.
    var open: GroupRoomRef?
    var screens: [GroupRoomRef: GroupRoomScreen] = [:]
    /// The New Group Chat sheet is up.
    var creating = false
    /// The Bot Screen full-screen cover currently requested (`hasOpenSheet` counts it).
    /// Setting a non-nil key mints a fresh `PresentedScreenCover` token so each presentation has
    /// a distinct identity.
    var screenCover: BotScreenKey? {
        get { presentedScreenCover?.key }
        set {
            if let newValue {
                if presentedScreenCover?.key != newValue {
                    presentedScreenCover = PresentedScreenCover(key: newValue)
                }
            } else {
                presentedScreenCover = nil
            }
        }
    }
    /// Token-identified Bot Screen cover mirrored from the active window's `WindowModalState`.
    var presentedScreenCover: PresentedScreenCover?
    /// Mirrors whether a Bot Screen cover is visibly mounted on screen (`screenCoverDidAppear`
    /// through `screenCoverDidDismiss`). Source of truth lives per window in `windowModals`.
    var screenCoverVisible = false
    /// Presentation token of the currently visible cover mirrored from `windowModals`.
    var visibleScreenCoverToken: UUID?
    var createError: String?
    var createBusy = false
    /// The bot-to-bot relay across gateways is on (stored; off by default).
    var relayEnabled = false
    var relayStatus: BotRelayStatus?
}

/// Bookkeeping the views never read.
final class GroupTasks {
    var poll: Task<Void, Never>?
    var relayChange: Task<Void, Never>?
    var listRefresh: [String: Task<Void, Never>] = [:]
    var listRead: [String: UUID] = [:]
    /// The last `groups.changed` broadcast ids seen (one frame reaches every open socket).
    var seenBroadcasts: [String] = []
    /// Rooms with a send on the wire, and the ones a Stop pressed meanwhile must cover.
    var sending: Set<GroupRoomRef> = []
    var stopCovers: Set<GroupRoomRef> = []
    /// Rooms being ended (one disband at a time).
    var disbanding: Set<GroupRoomRef> = []
    /// Rooms with a pushed re-read waiting behind the current read: a burst of pushes makes one.
    var pushReads: Set<GroupRoomRef> = []
    /// Attachments being saved (a second tap waits for the first).
    var saving: Set<String> = []
    /// Rooms with a read on the wire: reads serialise per room (the log is read by delta).
    var reads: [GroupRoomRef: Task<Void, Never>] = [:]
    /// Per-room ownership generation; cleared on disband/gateway-removal/shutdown so late post-await
    /// RPC completions can never resurrect a deleted room screen or issue follow-up reads.
    var screenGenerations: [GroupRoomRef: Int] = [:]
    var nextScreenGeneration = 0
    /// `ROOM_POLL_MS` and `ROOM_BACKSTOP_MS` (tests shorten them).
    var pollInterval: TimeInterval = LiveSync.groupRoomInterval(changeEvents: false)
    var backstopInterval: TimeInterval = LiveSync.groupRoomInterval(changeEvents: true)
    var lastListRead: [String: Date] = [:]
}

extension HermesAppModel {
    // MARK: - The list

    /// Rooms on every connected gateway, newest change first.
    var groupListings: [GroupRoomListing] {
        gateways.filter { isConnected($0.id) }.flatMap { gateway in
            (groups.rooms[gateway.id]?.value ?? []).map {
                GroupRoomListing(gatewayName: gateway.name, room: $0, ref: GroupRoomRef(gatewayId: gateway.id, roomId: $0.roomId))
            }
        }
        .sorted { $0.room.updatedAt > $1.room.updatedAt }
    }

    /// Gateways that run group chats themselves.
    var groupHosts: [GatewayConfig] {
        gateways.filter { isConnected($0.id) && groups.caps[$0.id]?.mode == .canonical }
    }

    func refreshGroupRooms(gatewayId: String) async {
        guard !isShutDown, isConnected(gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        let read = UUID()
        groupTasks.listRead[gatewayId] = read
        groupTasks.lastListRead[gatewayId] = Date()
        do {
            let caps = try await client.groupCapabilities(gatewayId: gatewayId, profile: nil)
            guard isLifecycleActive(lifecycle), groupTasks.listRead[gatewayId] == read else { return }
            groups.caps[gatewayId] = caps
            guard caps.mode != .unsupported else {
                groups.rooms[gatewayId] = .loaded([])
                return
            }
            let rooms = try await client.groupRooms(gatewayId: gatewayId, profile: nil)
            if isLifecycleActive(lifecycle), groupTasks.listRead[gatewayId] == read { groups.rooms[gatewayId] = .loaded(rooms) }
        } catch {
            if groupTasks.listRead[gatewayId] == read, groups.rooms[gatewayId]?.value == nil {
                groups.rooms[gatewayId] = .failed(error.hermesMessage)
            }
        }
    }

    func refreshAllGroupRooms() async {
        for gateway in gateways where isConnected(gateway.id) {
            await refreshGroupRooms(gatewayId: gateway.id)
        }
    }

    /// Bursts of changes: one list read after a short pause.
    func scheduleGroupListRefresh(_ gatewayId: String, after delay: TimeInterval = LiveSync.changeDebounceSeconds) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        groupTasks.listRefresh[gatewayId]?.cancel()
        groupTasks.listRefresh[gatewayId] = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(Int(delay * 1000)))
            guard !Task.isCancelled, let self, self.isLifecycleActive(lifecycle) else { return }
            await self.refreshGroupRooms(gatewayId: gatewayId)
        }
    }

    /// The Bots pane's poll: the room lists at most every 10 s (`groups.changed` moves them sooner).
    func groupListPollTick() async {
        for gateway in gateways where isConnected(gateway.id) {
            let since = groupTasks.lastListRead[gateway.id].map { Date().timeIntervalSince($0) } ?? .infinity
            if since >= 10 { await refreshGroupRooms(gatewayId: gateway.id) }
        }
    }

    func forgetGroups(gatewayId: String) {
        // The gateway is gone: sweep every room's in-memory state and persisted send-journal entry
        // for this gateway (including rooms never opened in this session), plus per-room cleanup
        // for test doubles.
        let roomIds = Set((groups.rooms[gatewayId]?.value ?? []).map(\.roomId)
            + groups.screens.keys.filter { $0.gatewayId == gatewayId }.map(\.roomId))
        for roomId in roomIds.sorted() {
            client.groupForget(gatewayId: gatewayId, profile: nil, roomId: roomId)
        }
        client.groupForgetGateway(gatewayId: gatewayId)
        groupTasks.listRefresh.removeValue(forKey: gatewayId)?.cancel()
        groupTasks.listRead[gatewayId] = nil
        for ref in Array(groupTasks.reads.keys) where ref.gatewayId == gatewayId {
            groupTasks.reads.removeValue(forKey: ref)?.cancel()
        }
        for ref in Array(groupTasks.screenGenerations.keys) where ref.gatewayId == gatewayId {
            groupTasks.screenGenerations.removeValue(forKey: ref)
        }
        groupTasks.sending = groupTasks.sending.filter { $0.gatewayId != gatewayId }
        groupTasks.stopCovers = groupTasks.stopCovers.filter { $0.gatewayId != gatewayId }
        groupTasks.pushReads = groupTasks.pushReads.filter { $0.gatewayId != gatewayId }
        groupTasks.disbanding = groupTasks.disbanding.filter { $0.gatewayId != gatewayId }
        groups.rooms[gatewayId] = nil
        groups.caps[gatewayId] = nil
        if groups.open?.gatewayId == gatewayId { closeGroupRoom() }
        groups.screens = groups.screens.filter { $0.key.gatewayId != gatewayId }
    }

    func shutdownGroups() {
        closeGroupRoom()
        groups.presentedScreenCover = nil
        groups.screenCoverVisible = false
        groups.visibleScreenCoverToken = nil
        groupTasks.relayChange?.cancel()
        groupTasks.relayChange = nil
        groupTasks.listRefresh.values.forEach { $0.cancel() }
        groupTasks.listRefresh.removeAll()
        groupTasks.listRead.removeAll()
        groupTasks.reads.values.forEach { $0.cancel() }
        groupTasks.reads.removeAll()
        groupTasks.screenGenerations.removeAll()
        groupTasks.pushReads.removeAll()
        groupTasks.sending.removeAll()
        groupTasks.stopCovers.removeAll()
        groupTasks.disbanding.removeAll()
        groupTasks.saving.removeAll()
    }

    /// `groups.changed`: re-read the open room when the push names it (or names none: something
    /// process-wide moved), and the list once the burst settles. A copy of a broadcast already read
    /// is skipped.
    func groupsChanged(gatewayId: String, payloadJson: String) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        let payload = (try? JSONSerialization.jsonObject(with: Data(payloadJson.utf8))) as? [String: Any] ?? [:]
        if let id = payload["broadcast_id"] as? String, !id.isEmpty {
            if groupTasks.seenBroadcasts.contains(id) { return }
            groupTasks.seenBroadcasts.append(id)
            if groupTasks.seenBroadcasts.count > 64 { groupTasks.seenBroadcasts.removeFirst() }
        }
        let rooms = payload["room_ids"] as? [String]
        if let open = groups.open, open.gatewayId == gatewayId, rooms == nil || rooms?.contains(open.roomId) == true,
           !groupTasks.pushReads.contains(open) {
            // One re-read queued behind the read on the wire covers every push until it starts.
            groupTasks.pushReads.insert(open)
            Task {
                await groupTasks.reads[open]?.value
                groupTasks.pushReads.remove(open)
                guard isLifecycleActive(lifecycle) else { return }
                await readGroupRoom(open)
            }
        }
        scheduleGroupListRefresh(gatewayId)
    }

    // MARK: - Opening and reading

    func groupScreen(_ ref: GroupRoomRef) -> GroupRoomScreen {
        groups.screens[ref] ?? GroupRoomScreen()
    }

    private func updateScreen(_ ref: GroupRoomRef, _ change: (inout GroupRoomScreen) -> Void) {
        var screen = groups.screens[ref] ?? GroupRoomScreen()
        change(&screen)
        groups.screens[ref] = screen
        if groupTasks.screenGenerations[ref] == nil {
            groupTasks.nextScreenGeneration &+= 1
            groupTasks.screenGenerations[ref] = groupTasks.nextScreenGeneration
        }
    }

    /// Mutates `ref`'s screen only if it still exists (never resurrects a disbanded or removed room).
    private func updateExistingScreen(_ ref: GroupRoomRef, _ change: (inout GroupRoomScreen) -> Void) {
        guard var screen = groups.screens[ref] else { return }
        change(&screen)
        groups.screens[ref] = screen
    }

    private func roomStillOwned(_ ref: GroupRoomRef, generation: Int?) -> Bool {
        guard !isShutDown,
              let generation,
              groups.screens[ref] != nil,
              gateway(ref.gatewayId) != nil,
              groupTasks.screenGenerations[ref] == generation
        else { return false }
        return true
    }

    func groupName(_ ref: GroupRoomRef) -> String {
        groups.screens[ref]?.state?.room.name
            ?? groups.rooms[ref.gatewayId]?.value?.first { $0.roomId == ref.roomId }?.name
            ?? "Group Chat"
    }

    /// Show a room in the main area: restore an unconfirmed send, read it from the start, then poll.
    func openGroupRoom(_ ref: GroupRoomRef) async {
        guard !isShutDown, gateway(ref.gatewayId) != nil else { return }
        let lifecycle = lifecycleGeneration
        groups.open = ref
        let pending = groupScreen(ref).hasOpened ? nil
            : client.groupPendingSend(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId)
        updateScreen(ref) { screen in
            screen.hasOpened = true
            screen.error = nil
            if let pending {
                screen.draft = pending.text
                screen.attachments = pending.attachments
                if pending.handedBack {
                    screen.pending = nil
                    screen.handedBackEventId = pending.eventId
                } else {
                    screen.pending = pending
                    screen.restoredPending = true
                    screen.handedBackEventId = nil
                }
            }
        }
        let gen = groupTasks.screenGenerations[ref]
        await readGroupRoom(ref, fresh: true)
        guard groups.open == ref, !Task.isCancelled, isLifecycleActive(lifecycle), roomStillOwned(ref, generation: gen) else { return }
        startGroupPoll()
        if let state = groups.screens[ref]?.state, !state.peers.isEmpty {
            let client = self.client
            Task { await client.groupRenewPeers(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, state: state) }
        }
    }

    func closeGroupRoom(_ ref: GroupRoomRef? = nil) {
        guard ref == nil || groups.open == ref else { return }
        groups.open = nil
        groupTasks.poll?.cancel()
        groupTasks.poll = nil
    }

    /// One room read at a time per room: poll, change events, reconnect, pull-to-refresh and the
    /// read after a write queue up instead of overlapping.
    func readGroupRoom(_ ref: GroupRoomRef, fresh: Bool = false) async {
        guard !isShutDown, groups.screens[ref] != nil, gateway(ref.gatewayId) != nil else { return }
        let lifecycle = lifecycleGeneration
        let gen = groupTasks.screenGenerations[ref]
        let previous = groupTasks.reads[ref]
        let read = Task { [weak self] in
            await previous?.value
            guard !Task.isCancelled, let self, self.isLifecycleActive(lifecycle) else { return }
            await self.readGroupRoomNow(ref, fresh: fresh, generation: gen)
        }
        groupTasks.reads[ref] = read
        await read.value
    }

    private func readGroupRoomNow(_ ref: GroupRoomRef, fresh: Bool, generation: Int?) async {
        guard roomStillOwned(ref, generation: generation) else { return }
        do {
            let read = try await client.groupRead(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, fresh: fresh)
            guard !Task.isCancelled, roomStillOwned(ref, generation: generation) else { return }
            updateExistingScreen(ref) { screen in
                screen.events = read.replaced ? read.events : screen.events + read.events
                screen.state = read.state
                screen.readError = nil
                // A fresh context replaces the details draft while nothing is being edited.
                if screen.details?.edited != true { screen.details = GroupDetailsDraft(read.state.context) }
                // The Stop notice stays while anything still waits on Retry or Discard.
                if let driver = read.state.driver, !driver.working, (driver.counts["stopping"] ?? 0) == 0, driver.pendingActions.isEmpty {
                    screen.stopNotice = false
                }
            }
        } catch {
            if !Task.isCancelled, roomStillOwned(ref, generation: generation) {
                updateExistingScreen(ref) { $0.readError = error.hermesMessage }
            }
        }
    }

    /// One poll for the shown room: every 2 s, or every 15 s once the gateway says it pushes
    /// `groups.changed` for the room (a failed read goes back to 2 s).
    func startGroupPoll() {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        groupTasks.poll?.cancel()
        groupTasks.poll = Task { [weak self] in
            while !Task.isCancelled {
                guard let self, self.isLifecycleActive(lifecycle), let open = self.groups.open else { return }
                let screen = self.groupScreen(open)
                let pushes = screen.state?.changeEvents == true && screen.readError == nil
                let wait = pushes ? self.groupTasks.backstopInterval : self.groupTasks.pollInterval
                try? await Task.sleep(for: .milliseconds(Int(wait * 1000)))
                guard !Task.isCancelled, self.isLifecycleActive(lifecycle), self.groups.open == open else { return }
                if self.isAppActive { await self.readGroupRoom(open) }
            }
        }
    }

    // MARK: - Composing

    func setGroupDraft(_ text: String) {
        guard let ref = groups.open else { return }
        if text != groupScreen(ref).draft { dropHandedBackSend(ref) }
        updateScreen(ref) { screen in
            guard !screen.composerLocked else { return }
            screen.draft = text
            screen.sendHint = nil
        }
    }

    /// The owner changed a handed-back send's words, files, or reply: the core forgets it atomically
    /// when its event id still matches, so a relaunch does not bring back what they edited away.
    private func dropHandedBackSend(_ ref: GroupRoomRef) {
        guard let eventId = groupScreen(ref).handedBackEventId, !groupScreen(ref).composerLocked else { return }
        updateScreen(ref) { $0.handedBackEventId = nil }
        _ = try? client.groupDropSendIfMatching(
            gatewayId: ref.gatewayId,
            profile: nil,
            roomId: ref.roomId,
            expectedEventId: eventId
        )
    }

    /// Hover Reply: continue that message's thread, addressed to the member who wrote it.
    func replyInGroup(to event: GroupEvent) {
        guard let ref = groups.open, !groupScreen(ref).composerLocked else { return }
        dropHandedBackSend(ref)
        updateExistingScreen(ref) { screen in
            guard !screen.composerLocked else { return }
            let member = screen.member(event.memberId)
            let name = member.map(Self.groupMemberName) ?? (event.own ? "You" : event.actorDisplayName ?? event.actorId)
            let quote = MarkdownBlock.splitLines(event.text).map { $0.trimmingCharacters(in: .whitespaces) }.first { !$0.isEmpty } ?? ""
            screen.reply = GroupReply(name: name, quote: quote, thread: event.threadId, handle: member?.handle)
            if let handle = member?.handle {
                let tag = "@\(handle)"
                if screen.draft.split(whereSeparator: \.isWhitespace).first != Substring(tag) {
                    screen.draft = "\(tag) \(screen.draft)"
                }
            }
        }
    }

    func cancelGroupReply() {
        guard let ref = groups.open, !groupScreen(ref).composerLocked, groupScreen(ref).reply != nil else { return }
        dropHandedBackSend(ref)
        updateExistingScreen(ref) { if !$0.composerLocked { $0.reply = nil } }
    }

    nonisolated static func groupMemberName(_ member: GroupMember) -> String {
        member.displayName ?? member.handle
    }

    /// Send the draft, or Retry the room's unconfirmed send exactly as it was. A peer's grant is
    /// renewed first when due. A Stop pressed while this is on the wire stops again behind it.
    func sendToGroup() async {
        guard let ref = groups.open, groupScreen(ref).canSend, !groupTasks.sending.contains(ref) else { return }
        let gen = groupTasks.screenGenerations[ref]
        let screen = groupScreen(ref)
        groupTasks.sending.insert(ref)
        updateExistingScreen(ref) { $0.busy = true; $0.error = nil; $0.sendHint = nil; $0.stopNotice = false }
        if let state = screen.state, !state.peers.isEmpty {
            await client.groupRenewPeers(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, state: state)
            // The renew can take a while: a Stop pressed meanwhile, or the room ending (or its
            // gateway removed), means nothing goes out. The words stay in the composer.
            let stopped = groupTasks.stopCovers.remove(ref) != nil
            guard !stopped, roomStillOwned(ref, generation: gen) else {
                groupTasks.sending.remove(ref)
                if roomStillOwned(ref, generation: gen) {
                    updateExistingScreen(ref) { s in
                        s.busy = false
                        if stopped { s.sendHint = "Stopped before sending. Your message is still here." }
                    }
                }
                return
            }
        }
        let draft = GroupDraft(text: screen.draft, threadId: screen.pending?.threadId ?? screen.reply?.thread, attachments: screen.attachments)
        var mayHavePosted = true
        do {
            let outcome = try await client.groupSend(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, draft: draft)
            guard roomStillOwned(ref, generation: gen) else {
                groupTasks.sending.remove(ref)
                groupTasks.stopCovers.remove(ref)
                return
            }
            switch outcome {
            case .sent:
                updateExistingScreen(ref) { s in
                    s.draft = ""; s.attachments = []; s.reply = nil; s.pending = nil; s.restoredPending = false
                    s.handedBackEventId = nil
                }
            case let .handedBack(message, pending):
                mayHavePosted = false
                updateExistingScreen(ref) { s in
                    s.pending = nil; s.restoredPending = false; s.handedBackEventId = pending.eventId
                    s.draft = pending.text; s.attachments = pending.attachments
                    s.sendHint = groupTasks.stopCovers.contains(ref) ? "Stopped before sending. Your message is still here." : message
                }
            case let .kept(message, pending):
                updateExistingScreen(ref) { s in
                    s.pending = pending; s.draft = pending.text; s.attachments = pending.attachments; s.sendHint = message
                    s.handedBackEventId = nil; s.restoredPending = false
                }
            }
        } catch {
            guard roomStillOwned(ref, generation: gen) else {
                groupTasks.sending.remove(ref)
                groupTasks.stopCovers.remove(ref)
                return
            }
            updateExistingScreen(ref) { $0.error = error.hermesMessage }
        }
        groupTasks.sending.remove(ref)
        updateExistingScreen(ref) { $0.busy = false }
        if groupTasks.stopCovers.remove(ref) != nil, mayHavePosted, roomStillOwned(ref, generation: gen) {
            _ = try? await client.groupStop(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, fresh: true, roomWorking: true)
        }
        if roomStillOwned(ref, generation: gen) {
            await readGroupRoom(ref)
        }
    }

    /// Stop the room's work (`groups.stop`); it stays available while a send is in flight and covers it.
    func stopGroup() async {
        guard let ref = groups.open, !groupScreen(ref).stopping else { return }
        let gen = groupTasks.screenGenerations[ref]
        if groupTasks.sending.contains(ref) { groupTasks.stopCovers.insert(ref) }
        updateExistingScreen(ref) { $0.stopping = true; $0.error = nil }
        do {
            _ = try await client.groupStop(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, fresh: false, roomWorking: groupScreen(ref).working)
            guard roomStillOwned(ref, generation: gen) else { return }
            updateExistingScreen(ref) { $0.stopNotice = true }
            await readGroupRoom(ref)
        } catch {
            guard roomStillOwned(ref, generation: gen) else { return }
            updateExistingScreen(ref) { $0.error = error.hermesMessage }
        }
        if roomStillOwned(ref, generation: gen) {
            updateExistingScreen(ref) { $0.stopping = false }
        }
    }

    /// One room write with the busy state and a re-read after it.
    private func groupWrite(_ ref: GroupRoomRef, _ write: () async throws -> Void) async -> Bool {
        guard !groupScreen(ref).busy else { return false }
        let gen = groupTasks.screenGenerations[ref]
        updateExistingScreen(ref) { $0.busy = true; $0.error = nil }
        var ok = true
        do { try await write() } catch {
            ok = false
            if roomStillOwned(ref, generation: gen) {
                updateExistingScreen(ref) { $0.error = error.hermesMessage }
            }
        }
        guard roomStillOwned(ref, generation: gen) else { return false }
        updateExistingScreen(ref) { $0.busy = false }
        await readGroupRoom(ref)
        return ok
    }

    func actOnGroup(_ action: GroupPendingAction, choice: String? = nil) async {
        guard let ref = groups.open else { return }
        let name = groupScreen(ref).member(action.memberId).map(Self.groupMemberName) ?? action.memberId
        _ = await groupWrite(ref) {
            try await client.groupAct(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, action: action, choice: choice, memberName: name)
        }
    }

    func continueGroup(discussionEventId: String) async {
        guard let ref = groups.open else { return }
        _ = await groupWrite(ref) {
            try await client.groupContinue(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, discussionEventId: discussionEventId)
        }
    }

    func renameGroup(_ name: String) async {
        guard !isShutDown, let ref = groups.open else { return }
        let lifecycle = lifecycleGeneration
        _ = await groupWrite(ref) {
            _ = try await client.groupRename(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, name: name)
        }
        guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil else { return }
        scheduleGroupListRefresh(ref.gatewayId)
    }

    func saveGroupContext(purpose: String, notes: String, routing: String?, leadMemberId: String?) async -> Bool {
        guard let ref = groups.open else { return false }
        let ok = await groupWrite(ref) {
            _ = try await client.groupSetContext(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, purpose: purpose, notes: notes, routing: routing, leadMemberId: leadMemberId)
        }
        if ok {
            updateExistingScreen(ref) { screen in
                // An edit that landed while the write was on the wire keeps the draft marked.
                if let draft = screen.details, draft.purpose == purpose, draft.notes == notes,
                   draft.routing.method == routing, draft.routing.leadMemberId == leadMemberId {
                    screen.details?.edited = false
                }
            }
        }
        return ok
    }

    /// End a room. It closes and leaves the list only once its tombstone confirms it ended.
    func disbandGroup(_ ref: GroupRoomRef) async -> String? {
        guard !isShutDown, !groupTasks.disbanding.contains(ref) else { return nil }
        let lifecycle = lifecycleGeneration
        groupTasks.disbanding.insert(ref)
        defer { groupTasks.disbanding.remove(ref) }
        let name = groupName(ref)
        do {
            try await client.groupDisband(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId)
        } catch {
            return isLifecycleActive(lifecycle) ? error.hermesMessage : nil
        }
        guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil else { return nil }
        if groups.open == ref { closeGroupRoom() }
        groupTasks.reads.removeValue(forKey: ref)?.cancel()
        groupTasks.screenGenerations.removeValue(forKey: ref)
        groupTasks.sending.remove(ref)
        groupTasks.stopCovers.remove(ref)
        groupTasks.pushReads.remove(ref)
        groupTasks.listRead[ref.gatewayId] = nil
        groups.screens[ref] = nil
        if case .loaded(let rooms) = groups.rooms[ref.gatewayId] {
            groups.rooms[ref.gatewayId] = .loaded(rooms.filter { $0.roomId != ref.roomId })
        }
        lastNotice = "Ended “\(name)”."
        scheduleGroupListRefresh(ref.gatewayId)
        return nil
    }

    /// Retry seating a peer member that has not joined (or whose access ended).
    func rejoinGroupPeer(_ memberId: String) async {
        guard let ref = groups.open, !groupScreen(ref).rejoining.contains(memberId) else { return }
        let gen = groupTasks.screenGenerations[ref]
        updateExistingScreen(ref) { $0.rejoining.insert(memberId) }
        do {
            try await client.groupRejoinPeer(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, memberId: memberId)
            guard roomStillOwned(ref, generation: gen) else { return }
            updateExistingScreen(ref) { $0.unjoined[memberId] = nil }
        } catch {
            guard roomStillOwned(ref, generation: gen) else { return }
            updateExistingScreen(ref) { $0.unjoined[memberId] = error.hermesMessage }
        }
        if roomStillOwned(ref, generation: gen) {
            updateExistingScreen(ref) { $0.rejoining.remove(memberId) }
            await readGroupRoom(ref)
        }
    }

    // MARK: - Files

    /// Upload files one at a time for the next message (`groups.attachment.upload`).
    func attachToGroup(_ files: [(name: String, data: Data)]) async {
        guard let ref = groups.open, !groupScreen(ref).composerLocked, !groupScreen(ref).uploading else { return }
        let gen = groupTasks.screenGenerations[ref]
        updateExistingScreen(ref) { $0.uploading = true; $0.error = nil }
        for file in files {
            guard roomStillOwned(ref, generation: gen) else { return }
            do {
                let rawData = file.data
                let encoded = await Task.detached(priority: .userInitiated) {
                    rawData.base64EncodedString()
                }.value
                guard roomStillOwned(ref, generation: gen) else { return }
                let attachment = try await client.groupUpload(
                    gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, name: file.name,
                    mime: Self.mimeType(for: file.name), dataBase64: encoded
                )
                guard roomStillOwned(ref, generation: gen) else { return }
                // Adding an attachment mutates the draft, so any handed-back journal must be
                // dropped before the next relaunch could restore the older draft over it.
                dropHandedBackSend(ref)
                updateExistingScreen(ref) { $0.attachments.append(attachment) }
            } catch {
                guard roomStillOwned(ref, generation: gen) else { return }
                updateExistingScreen(ref) { $0.error = "Could not attach \(file.name): \(error.hermesMessage)" }
            }
        }
        if roomStillOwned(ref, generation: gen) {
            updateExistingScreen(ref) { $0.uploading = false }
        }
    }

    func removeGroupAttachment(_ id: String) {
        guard let ref = groups.open else { return }
        dropHandedBackSend(ref)
        updateScreen(ref) { screen in
            guard !screen.composerLocked else { return }
            screen.attachments.removeAll { $0.attachmentId == id }
        }
    }

    func saveGroupAttachment(_ attachment: GroupAttachment, of event: GroupEvent) async {
        guard !isShutDown, let ref = groups.open, !groupTasks.saving.contains(attachment.attachmentId) else { return }
        let lifecycle = lifecycleGeneration
        groupTasks.saving.insert(attachment.attachmentId)
        defer { groupTasks.saving.remove(attachment.attachmentId) }
        do {
            let data = try await client.groupDownload(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId, eventId: event.eventId, attachmentId: attachment.attachmentId)
            // The owner left the room or app shut down while it downloaded: no save picker.
            guard isLifecycleActive(lifecycle), groups.open == ref else { return }
            guard let fileSaver else {
                lastError = "Saving files is not available here."
                return
            }
            if case .failed(let message) = await fileSaver.save(data, suggestedName: GroupPhoneRules.fileName(attachment.name), contentType: attachment.mime) {
                lastError = "Could not save \(attachment.name): \(message)"
            }
        } catch {
            lastError = "Could not download \(attachment.name): \(error.hermesMessage)"
        }
    }

    static func mimeType(for name: String) -> String {
        #if canImport(UniformTypeIdentifiers)
        let ext = (name as NSString).pathExtension
        if !ext.isEmpty, let type = UTType(filenameExtension: ext), let mime = type.preferredMIMEType { return mime }
        #endif
        return "application/octet-stream"
    }

    // MARK: - Creating

    /// Bots a new room may seat with `hostId` as its home: its own bots (those `groups.create` will
    /// seat), and reachable bots on other connected gateways when the host seats peers.
    func groupCandidates(hostId: String) -> [RosterBot] {
        let caps = groups.caps[hostId]
        let seatable = caps?.seatableProfiles.map(Set.init)
        return botRoster.filter { bot in
            guard bot.reachable, isConnected(bot.gatewayId), !bot.isHidden else { return false }
            if bot.gatewayId == hostId { return seatable?.contains(bot.name) ?? true }
            return caps?.seatsPeers == true
        }
    }

    func defaultGroupName(_ bots: [RosterBot], hostId: String) -> String {
        let taken = (groups.rooms[hostId]?.value ?? []).map(\.name)
        return groupDefaultName(names: bots.map(botDisplayName), taken: taken)
    }

    /// Create a room on `hostId` and open it. Returns why it failed, or nil.
    func createGroup(hostId: String, name: String, bots: [RosterBot]) async -> String? {
        guard !isShutDown else { return nil }
        let lifecycle = lifecycleGeneration
        do {
            let ref = try await createGroupRoom(hostId: hostId, name: name, bots: bots)
            guard isLifecycleActive(lifecycle) else { return nil }
            groups.creating = false
            await openGroupRoom(ref)
            return nil
        } catch {
            return isLifecycleActive(lifecycle) ? error.hermesMessage : nil
        }
    }

    /// Create without opening it. The phone pushes the room once its creation sheet is down.
    func createGroupRoom(hostId: String, name: String, bots: [RosterBot]) async throws -> GroupRoomRef {
        guard !isShutDown else { throw CancellationError() }
        let lifecycle = lifecycleGeneration
        guard !groups.createBusy else { throw HermesError.Unavailable(message: "A group chat is already being created.") }
        guard groupHosts.contains(where: { $0.id == hostId }) else {
            throw HermesError.Unavailable(message: "Choose a connected gateway that runs group chats.")
        }
        let candidates = Set(groupCandidates(hostId: hostId).map(\.id))
        let selected = Set(bots.map(\.id))
        guard (2...6).contains(bots.count), selected.count == bots.count, selected.isSubset(of: candidates) else {
            throw HermesError.Unavailable(message: "Choose two to six available bots.")
        }
        let entered = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let picks = bots.map { bot in
            GroupMemberPick(
                gatewayId: bot.gatewayId, profile: bot.name, handle: BotRules.handle(bot),
                displayName: botDisplayName(bot), connectionLabel: bot.gatewayName
            )
        }
        groups.createBusy = true
        defer { groups.createBusy = false }
        let outcome = try await client.groupCreate(
            gatewayId: hostId, profile: nil,
            name: entered.isEmpty ? defaultGroupName(bots, hostId: hostId) : String(entered.prefix(64)), picks: picks
        )
        let ref = GroupRoomRef(gatewayId: hostId, roomId: outcome.room.roomId)
        if isLifecycleActive(lifecycle), gateway(hostId) != nil {
            groupTasks.listRead[hostId] = nil
            var rooms = groups.rooms[hostId]?.value ?? []
            rooms.removeAll { $0.roomId == outcome.room.roomId }
            rooms.insert(outcome.room, at: 0)
            groups.rooms[hostId] = .loaded(rooms)
            updateScreen(ref) { screen in
                for problem in outcome.unjoined { screen.unjoined[problem.memberId] = problem.message }
                screen.detailsOpen = !outcome.unjoined.isEmpty
            }
        }
        return ref
    }

    func setGroupDetails(_ open: Bool, for ref: GroupRoomRef) {
        guard groups.screens[ref] != nil else { return }
        updateScreen(ref) { $0.detailsOpen = open }
    }

    // MARK: - The details draft

    /// The room-details draft. Reads can run in a view's body, so a missing draft is seeded
    /// without writing back; the next room read stores it, and `editGroupDetails` seeds it on the
    /// first edit.
    func groupDetailsDraft(_ ref: GroupRoomRef) -> GroupDetailsDraft {
        groups.screens[ref]?.details ?? GroupDetailsDraft(groups.screens[ref]?.state?.context)
    }

    /// The details form has unsaved edits.
    func groupDetailsEdited(_ ref: GroupRoomRef) -> Bool {
        groups.screens[ref]?.detailsEdited == true
    }

    /// One edit of the details form: the draft is kept in the screen and marked unsaved.
    func editGroupDetails(_ ref: GroupRoomRef, _ change: (inout GroupDetailsDraft) -> Void) {
        guard groups.screens[ref] != nil else { return }
        updateScreen(ref) { screen in
            var draft = screen.details ?? GroupDetailsDraft(screen.state?.context)
            change(&draft)
            draft.edited = true
            screen.details = draft
        }
    }

    /// Drop the unsaved edits: the draft goes back to the room's saved context.
    func discardGroupDetails(_ ref: GroupRoomRef) {
        guard groups.screens[ref] != nil else { return }
        updateScreen(ref) { $0.details = GroupDetailsDraft($0.state?.context) }
    }

    func requestNewGroupChat() {
        groups.createError = nil
        groups.creating = true
        Task { await refreshAllGroupRooms() }
    }
}

// MARK: - The bot relay

extension HermesAppModel {
    static let botRelayDefaultsKey = "botRelayEnabled"

    /// Turn the relay on or off and remember it. Off by default: nothing tells this app whether a
    /// Hermes Desktop already relays the same gateways, and two relays undo each other's work.
    func setBotRelayEnabled(_ enabled: Bool) {
        groups.relayEnabled = enabled
        defaults.set(enabled, forKey: Self.botRelayDefaultsKey)
        queueBotRelayChange(enabled)
    }

    /// Start-up: apply the stored choice once the gateways have connected.
    func applyStoredBotRelay() async {
        let enabled = defaults.bool(forKey: Self.botRelayDefaultsKey)
        groups.relayEnabled = enabled
        if enabled, groupTasks.relayChange == nil { queueBotRelayChange(true) }
        await groupTasks.relayChange?.value
    }

    func refreshBotRelayStatus() {
        groups.relayStatus = client.botRelayStatus()
    }

    private func queueBotRelayChange(_ enabled: Bool) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        let previous = groupTasks.relayChange
        groupTasks.relayChange = Task { [weak self] in
            await previous?.value
            guard let self, !Task.isCancelled, self.isLifecycleActive(lifecycle) else { return }
            await client.setBotRelay(enabled: enabled)
            guard self.isLifecycleActive(lifecycle) else { return }
            refreshBotRelayStatus()
        }
    }
}
