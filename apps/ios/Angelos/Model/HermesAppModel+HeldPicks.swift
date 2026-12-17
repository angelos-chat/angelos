import Foundation
import HermesCore

/// The composer while a chat's live history loads (§3o.C), the rule Android and the Mac keep too
/// (core `held_picks`). Typing works. Send's place shows a loading mark and nothing is sent. The
/// model, effort, fast mode and approval mode can be picked: a pick shows at once, is held here by
/// tab, and goes once the history is in, one at a time in the core's order, before Send comes
/// back. Not a single `config.set` goes before: a bot's placeholder has no chat yet, and a chat not
/// yet resumed may refuse it. A failed read keeps the picks for Retry; a closed tab drops them.
extension HermesAppModel {
    private func held(_ tabId: ChatTab.ID) -> HeldPicks { heldPicks[tabId] ?? HeldPicks() }

    /// A pick is held, not sent: the chat's live history is not in (loading, or a failed read
    /// waiting for Retry), or earlier picks are still being applied. A draft keeps its own choices
    /// (`tab.draft`).
    func holdsPicks(for tab: ChatTab) -> Bool {
        guard tab.sessionId != nil else { return false }
        return composerHoldsPicks(historyIn: historyReady(for: tab), held: held(tab.id))
    }

    /// Send may go: the live history is in and nothing picked meanwhile waits to be applied.
    func sendReady(for tab: ChatTab) -> Bool {
        historyReady(for: tab) && !holdsPicks(for: tab)
    }

    /// Send's place shows the loading mark (§3o.C): the history is on its way, or the picks made
    /// meanwhile are being applied. A failed read, a gateway that is not connected or paused, and
    /// a draft keep their Send as before.
    func sendLoading(for tab: ChatTab) -> Bool {
        guard tab.sessionId != nil else { return false }
        let view = historyView(for: tab)
        let connected = isConnected(tab.gatewayId) && !isGatewayPaused(tab.gatewayId)
        return composerSendLoading(connected: connected, historyLoading: view == .skeleton || view == .loadingNew,
                                   historyIn: view.sendReady, held: held(tab.id))
    }

    /// What the model, effort and approval pills of `tabId` show: `ref`'s info with the held picks
    /// over it, so the history's model never replaces a pick on screen.
    func shownInfo(_ ref: SessionRef, in tabId: ChatTab.ID) -> SessionInfoUpdate {
        heldPicksShown(held: held(tabId), reported: sessionBox(for: ref)?.info ?? .empty)
    }

    /// Holds `pick` for `tabId` while its history is not in; `false` when it goes now, as before.
    @discardableResult
    func holdPick(_ pick: HeldPick, in tabId: ChatTab.ID) -> Bool {
        guard let tab = tab(tabId), holdsPicks(for: tab) else { return false }
        heldPicks[tabId] = heldPicksHold(held: held(tabId), pick: pick)
        return true
    }

    // MARK: The pills' choices

    func pickModel(_ name: String, provider: String?, in tabId: ChatTab.ID) async {
        if holdPick(.model(model: name, provider: provider), in: tabId) { return }
        guard let ref = liveRef(tabId) else { return }
        await setModel(ref, model: name, provider: provider)
    }

    func pickReasoning(_ effort: String, in tabId: ChatTab.ID) async {
        if holdPick(.reasoning(effort: effort), in: tabId) { return }
        guard let ref = liveRef(tabId) else { return }
        await setReasoning(ref, effort: effort)
    }

    func pickFast(_ enabled: Bool, in tabId: ChatTab.ID) async {
        if holdPick(.fast(enabled: enabled), in: tabId) { return }
        guard let ref = liveRef(tabId) else { return }
        await setFast(ref, enabled: enabled)
    }

    /// "Off" (never ask) is picked only after its yes, as before; the yes is held like any pick.
    func pickApprovalMode(_ mode: String, in tabId: ChatTab.ID) async {
        if holdPick(.approvalMode(mode: mode), in: tabId) { return }
        guard let ref = liveRef(tabId) else { return }
        await setApprovalMode(ref, mode: mode)
    }

    /// The chat `tabId` shows, when there is one on the gateway (a bot's placeholder has none).
    private func liveRef(_ tabId: ChatTab.ID) -> SessionRef? {
        guard let ref = tab(tabId)?.ref, !ref.sessionId.isEmpty else { return nil }
        return ref
    }

    // MARK: Applying them

    /// `ref`'s history is in: what was picked meanwhile in the tabs showing it goes now.
    func applyHeldPicks(_ ref: SessionRef) async {
        for tabId in tabs.filter({ $0.ref == ref }).map(\.id) where heldPicks[tabId] != nil {
            await applyHeldPicks(in: tabId)
        }
    }

    /// One pick at a time, in the core's order (model, effort, fast, approvals), through the
    /// pickers' own calls; Send comes back once nothing is held. A refusal says so as the picker
    /// does (a guarded model asks first), and the pill shows the gateway's value again. A read that
    /// starts meanwhile keeps the rest for when it lands; a closed tab takes its picks with it. A
    /// chat whose read has not started yet (just retargeted) waits for it.
    func applyHeldPicks(in tabId: ChatTab.ID) async {
        guard !applyingPicks.contains(tabId) else { return }
        applyingPicks.insert(tabId)
        defer { applyingPicks.remove(tabId) }
        while let current = self.tab(tabId), let ref = current.ref, !ref.sessionId.isEmpty, historyReady(for: current),
              sessions[ref]?.historyLoaded == true, let next = heldPicksNext(held: held(tabId)) {
            switch next {
            case let .model(name, provider): await setModel(ref, model: name, provider: provider)
            case let .reasoning(effort): await setReasoning(ref, effort: effort)
            case let .fast(enabled): await setFast(ref, enabled: enabled)
            case let .approvalMode(mode): await setApprovalMode(ref, mode: mode)
            }
            guard self.tab(tabId)?.ref == ref else { return }
            let left = heldPicksSettle(held: held(tabId), done: next)
            heldPicks[tabId] = heldPicksIsEmpty(held: left) ? nil : left
        }
    }

    /// The picks of a tab that gives way to `other` (a bot's placeholder, or the copy of another of
    /// the bot's chats, when the chat the gateway names is open there): the core carries them only
    /// to a chat of the same gateway and profile.
    func carryHeldPicks(from tabId: ChatTab.ID, to other: ChatTab.ID) {
        guard let picks = heldPicks.removeValue(forKey: tabId), let from = tab(tabId), let to = tab(other) else { return }
        let carried = heldPicksCarry(held: picks, into: held(other), fromGateway: from.gatewayId, fromProfile: from.profile,
                                     toGateway: to.gatewayId, toProfile: to.profile)
        heldPicks[other] = heldPicksIsEmpty(held: carried) ? nil : carried
    }
}
