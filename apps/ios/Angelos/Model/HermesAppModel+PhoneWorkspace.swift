import Foundation
import HermesCore

/// The phone's workspace screen and the strips over a chat. The rail's own work (the reads, the
/// writes and their questions) is `HermesAppModel+Workspace.swift`'s; the Mac routed it to the
/// focused tab, but no tab is selected while the workspace covers its chat (`showingChats`), so the
/// phone names the chat's session every time.
extension HermesAppModel {
    // MARK: - The workspace screen

    /// The pane the workspace shows: the one shown last, or Files when that was a pane the phone
    /// does not offer (the Mac rail's).
    var workspacePane: RailPane {
        RailPane.phone.contains(preferences.railPane) ? preferences.railPane : .files
    }

    /// The panes the workspace offers `t`: Files and Changes only while it is in a stored project.
    func workspacePanes(_ t: SessionTarget) -> [RailPane] {
        RailPane.phone(inProject: rail.projectRoots[t.ref] != nil)
    }

    /// The pane the workspace shows `t`: the one shown last, else the first it offers. Outside a
    /// project that is Processes, and the owner's Files or Changes waits for the next project chat.
    func shownWorkspacePane(_ t: SessionTarget) -> RailPane {
        let offered = workspacePanes(t)
        return offered.contains(workspacePane) ? workspacePane : offered[0]
    }

    /// Show `pane` from now on, also after a relaunch (the Mac kept its rail pane the same way).
    func showWorkspacePane(_ pane: RailPane) {
        guard RailPane.phone.contains(pane) else { return }
        updatePreferences { $0.railPane = pane }
        syncPreviewActivity(reconcileNow: pane == .preview)
    }

    /// The session a chat's workspace shows; nil for a new chat until its first message makes one.
    func workspaceTarget(_ tabId: ChatTab.ID) -> SessionTarget? {
        guard let tab = tab(tabId), let ref = tab.ref else { return nil }
        return target(ref, profile: tab.profile, title: nil)
    }

    /// Read what `pane` shows for `t`, unless it is there already or on its way; `force` reads it
    /// again (pull to refresh). A failed read is tried again each time the pane shows. Nothing is
    /// read while the gateway is down, so what was read last stays on screen.
    func loadWorkspacePane(_ t: SessionTarget, _ pane: RailPane, force: Bool = false) async {
        guard isOpen(t.ref), isConnected(t.ref.gatewayId) else { return }
        switch pane {
        case .files:
            if force || Self.needsReading(rail.files[t.ref]?.root) { await refreshFiles(t) }
        case .review:
            if force || Self.needsReading(rail.reviews[t.ref]?.files) { await refreshReview(t) }
        case .activity:
            // The processes were read when the chat opened; the subagents only now.
            if force || Self.needsReading(rail.activity[t.ref]?.roster) { await refreshActivity(t) }
        case .preview:
            syncPreviewActivity(reconcileNow: true)
        default:
            break
        }
    }

    /// A pane's state that wants a read: none yet, or a failed one (not one on its way).
    private static func needsReading<Value>(_ state: LoadState<Value>?) -> Bool {
        switch state {
        case .none, .failed?: true
        case .loading?, .loaded?: false
        }
    }

    /// While the Processes pane or a process's output shows, read the chat's subagents and
    /// processes every `interval`. Reference-counted per session so pushing `ProcessOutputView`
    /// over `WorkspaceProcessesPane` shares one single poll loop instead of running two.
    func pollWorkspaceActivity(_ t: SessionTarget, every interval: Duration = .seconds(5)) async {
        guard !isShutDown, isOpen(t.ref) else { return }
        let ref = t.ref
        let subscriberId = UUID()
        let poller: WorkspaceActivityPoller
        if let existing = workspaceActivityPollers[ref] {
            poller = existing
        } else {
            let created = WorkspaceActivityPoller(target: t)
            workspaceActivityPollers[ref] = created
            poller = created
        }
        poller.target = t
        poller.subscribers.insert(subscriberId)
        if poller.task == nil {
            let lifecycle = lifecycleGeneration
            poller.task = Task { [weak self] in
                defer {
                    self?.finishWorkspaceActivityPoller(ref: ref, expected: poller)
                }
                while !Task.isCancelled {
                    try? await Task.sleep(for: interval)
                    guard !Task.isCancelled, let self, self.isLifecycleActive(lifecycle), self.isOpen(ref) else { break }
                    guard self.workspaceActivityPollers[ref] === poller, !poller.subscribers.isEmpty else { break }
                    guard self.isConnected(ref.gatewayId), self.isAppActive else { continue }
                    await self.refreshActivity(poller.target)
                }
            }
        }
        defer {
            releaseWorkspaceActivitySubscriber(ref: ref, subscriberId: subscriberId, poller: poller)
        }
        await withTaskCancellationHandler {
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                if Task.isCancelled
                    || self.workspaceActivityPollers[ref] !== poller
                    || !poller.subscribers.contains(subscriberId)
                    || poller.task == nil
                {
                    continuation.resume()
                } else {
                    poller.waiters[subscriberId] = continuation
                }
            }
        } onCancel: {
            Task { @MainActor [weak self] in
                self?.releaseWorkspaceActivitySubscriber(ref: ref, subscriberId: subscriberId, poller: poller)
            }
        }
    }

    private func releaseWorkspaceActivitySubscriber(
        ref: SessionRef,
        subscriberId: UUID,
        poller: WorkspaceActivityPoller
    ) {
        poller.subscribers.remove(subscriberId)
        if let waiter = poller.waiters.removeValue(forKey: subscriberId) {
            waiter.resume()
        }
        if poller.subscribers.isEmpty, workspaceActivityPollers[ref] === poller {
            poller.task?.cancel()
            poller.task = nil
            workspaceActivityPollers[ref] = nil
        }
    }

    private func finishWorkspaceActivityPoller(ref: SessionRef, expected: WorkspaceActivityPoller) {
        expected.task = nil
        if workspaceActivityPollers[ref] === expected {
            workspaceActivityPollers[ref] = nil
        }
        expected.resumeAllWaiters()
    }

    func stopWorkspaceActivityPoller(for ref: SessionRef) {
        guard let poller = workspaceActivityPollers.removeValue(forKey: ref) else { return }
        poller.task?.cancel()
        poller.task = nil
        poller.subscribers.removeAll()
        poller.resumeAllWaiters()
    }

    func stopWorkspaceActivityPollers(gatewayId: String) {
        for ref in Array(workspaceActivityPollers.keys) where ref.gatewayId == gatewayId {
            stopWorkspaceActivityPoller(for: ref)
        }
    }

    func stopAllWorkspaceActivityPollers() {
        for ref in Array(workspaceActivityPollers.keys) {
            stopWorkspaceActivityPoller(for: ref)
        }
    }

    /// One background process of `ref` as its output page shows it: the live stream once chunks
    /// came (`agent.terminal.output`), else the tail `process.list` gave. Nil when neither the list
    /// nor a stream knows it.
    func processOutput(_ ref: SessionRef, processId: String) -> ProcessOutput? {
        guard let pane = rail.activity[ref] else { return nil }
        let listed = pane.processes?.value
        let process = listed?.first { $0.processId == processId }
        guard process != nil || pane.terminalStreams.snapshot(for: processId) != nil else { return nil }
        let raw = pane.terminalStreams.displayText(for: processId, fallbackTail: process?.outputTail ?? "")
        // A stream the gateway's list no longer names has ended; before the list came, it runs
        // until it closes.
        let running = !pane.terminalStreams.isClosed(processId) && (process?.isRunning ?? (listed == nil))
        return ProcessOutput(process: process, lines: TerminalText.lines(raw), isRunning: running)
    }

    // MARK: - Other chats at work

    /// The open chats other than `ref` that run a turn or wait on the owner, in the order they were
    /// opened, the waiting ones first (Android's `otherChats`). On the phone these are the chats
    /// the owner left while they worked: they stay open until done (`closeIdleTabs`).
    func chatsAtWork(besides ref: SessionRef?) -> ChatsAtWork {
        var seen: Set<SessionRef> = []
        var waiting: [OtherChat] = []
        var running: [OtherChat] = []
        for tab in tabs {
            guard let other = tab.ref, other != ref, seen.insert(other).inserted, let mark = sessionMarks[other] else { continue }
            let name = title(for: other, fallback: sidebarRow(for: other)?.title)
            if mark.pendingRequests > 0 {
                waiting.append(OtherChat(tabId: tab.id, ref: other, title: name, waiting: true))
            } else if mark.isRunning {
                running.append(OtherChat(tabId: tab.id, ref: other, title: name, waiting: false))
            }
        }
        return ChatsAtWork(chats: waiting + running)
    }
}

/// Shared reference-counted activity poller for a single session so Workspace and Process-detail
/// screens never run duplicate polling loops simultaneously.
@MainActor
final class WorkspaceActivityPoller {
    var target: SessionTarget
    var subscribers: Set<UUID> = []
    var waiters: [UUID: CheckedContinuation<Void, Never>] = [:]
    var task: Task<Void, Never>?

    init(target: SessionTarget) {
        self.target = target
    }

    func resumeAllWaiters() {
        let pending = Array(waiters.values)
        waiters.removeAll()
        for continuation in pending {
            continuation.resume()
        }
    }
}
