import Foundation
import HermesCore

/// The chat's own controls that the Mono chat surface adds.
extension HermesAppModel {
    // MARK: Show reasoning (rule R14)

    /// Read the chat's own "Show reasoning" (the session's `show_reasoning`), for its ⋯ menu. A
    /// gateway that cannot say leaves the item as it was.
    func loadShowReasoning(_ ref: SessionRef) async {
        guard !isShutDown, isConnected(ref.gatewayId) else { return }
        do {
            let shown = try await client.sessionShowReasoning(
                gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: sessionBox(for: ref)?.profile
            )
            guard !isShutDown else { return }
            chatShowsReasoning[ref] = shown
        } catch {
            // Older gateways answer nothing for the key: the menu shows no tick.
        }
    }

    /// Show or hide this chat's reasoning. Only the session's flag changes (`config.set
    /// show_reasoning` with its session), never the global `display.show_reasoning`.
    func setShowReasoning(_ ref: SessionRef, shown: Bool) async {
        guard isConnected(ref.gatewayId) else {
            lastError = HermesError.NotConnected.message
            return
        }
        do {
            let now = try await client.setSessionShowReasoning(
                gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: sessionBox(for: ref)?.profile, shown: shown
            )
            chatShowsReasoning[ref] = now
        } catch {
            lastError = error.hermesMessage
        }
    }

    // MARK: Message actions (rule R7)

    /// Whether a chat's history may be rewound, branched or retried now: no turn running, no edit
    /// of the session in flight, and the live history loaded.
    func chatIsIdle(_ ref: SessionRef) -> Bool {
        guard let box = sessionBox(for: ref) else { return false }
        return !box.isRunning && box.historyLoaded && !busySessions.contains(ref)
    }

    // MARK: Processes sheet

    /// Stop every process and agent the chat left running (the sheet's Stop all).
    func stopAllBackgroundWork(_ ref: SessionRef) async {
        guard let target = railTarget(for: ref) else { return }
        let activity = backgroundActivity(ref)
        for process in activity.processes {
            await killProcess(target, processId: process.processId)
        }
        for agent in activity.subagents {
            await interruptSubagent(target, subagentId: agent.id)
        }
    }
}
