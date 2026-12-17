import Foundation
import HermesCore

/// Typed slash commands. The core's registry (`resolveSlashCommand`, desktop's
/// `desktop-slash-commands.ts`) says how each is fulfilled: an action of this app, a picker, a run
/// on the gateway (`slash.exec`), or why it has no surface here. Sending everything to
/// `slash.exec` failed, as the gateway runs only its reviewed read and control commands there.
extension HermesAppModel {
    func runSlash(_ command: String, in tabId: ChatTab.ID) async {
        guard let tab = tab(tabId) else { return }
        guard let route = resolveSlashCommand(text: command, catalog: commands[tab.gatewayId] ?? []) else {
            note("Type a command name after the slash.", in: tabId)
            return
        }
        switch route.surface {
        case .unavailable(let message):
            note(message, in: tabId)
        case .picker(let picker):
            switch picker {
            case .model: modelPickerRequest = tabId
            case .session: isCommandPalettePresented = true
            }
        case .exec(let blocked):
            if let blocked {
                note(blocked, in: tabId)
            } else {
                await runOnGateway(command, route: route, in: tabId)
            }
        case .action(let action):
            await run(action, route: route, in: tabId)
        }
    }

    /// Desktop's action handlers, on what this app already has. Actions with no UI here yet say so
    /// instead of reaching the gateway, which would refuse them.
    private func run(_ action: SlashAction, route: SlashRoute, in tabId: ChatTab.ID) async {
        guard let tab = tab(tabId) else { return }
        let arg = route.arg
        switch action {
        case .new:
            newSession(gatewayId: tab.gatewayId, profile: tab.profile)
            // The phone shows the new chat over this one.
            showOnPhone(selectedTabId)
            return
        case .help:
            // A new chat has no transcript to hold the list: the palette shows the same commands.
            if let ref = tab.ref, sessions[ref] != nil {
                appendNotice(helpText(gatewayId: tab.gatewayId), to: ref)
            } else {
                isCommandPalettePresented = true
            }
            return
        case .palette:
            isCommandPalettePresented = true
            return
        case .queue:
            if arg.isEmpty {
                let count = tab.ref.flatMap { sessions[$0]?.queued.count } ?? 0
                note(count == 1 ? "1 prompt is queued." : "\(count) prompts are queued.", in: tabId)
            } else {
                // The owner runs it after the current turn, or now when none runs.
                await submit(arg, in: tabId, asCommand: false)
            }
            return
        case .reasoning where tab.ref == nil:
            if let effort = reasoningLevel(arg, in: tabId) { setDraftReasoning(tabId, effort: effort) }
            return
        case .profile:
            // Only a new chat has the profile pill; a chat with a session keeps its profile.
            note(tab.ref == nil
                ? "Switch profiles from the profile menu in the composer."
                : "This chat stays in the “\(tab.profile)” profile. Start a new chat to choose another.", in: tabId)
            return
        case .history:
            note("This chat shows the conversation's history.", in: tabId)
            return
        case .agents, .branch, .compress, .reasoning, .retry, .rollback, .steer, .stop, .title, .undo, .yolo:
            break
        case .btw, .background:
            await runSideTask(btw: action == .btw, route: route, in: tabId)
            return
        case .browser, .config, .export, .handoff, .hatch, .import, .journey, .pet, .save, .skin,
             .timestamps, .wake:
            note("\(route.name) isn't available in this app yet.", in: tabId)
            return
        }

        // The rest act on the chat's session.
        guard let ref = tab.ref else {
            note("\(route.name) needs a conversation. Send a message first.", in: tabId)
            return
        }
        let t = target(ref, profile: tab.profile, title: nil)
        switch action {
        case .stop:
            if sessions[ref]?.isRunning == true { await interrupt(ref) }
            await stopAllProcesses(t)
        case .branch:
            await branchAndShow(t)
        case .compress:
            await compress(t, focus: arg.isEmpty ? nil : arg)
        case .undo:
            guard let turns = arg.isEmpty ? 1 : UInt32(arg), turns > 0 else {
                note("Usage: /undo [N], where N is how many of your messages to remove.", in: tabId)
                return
            }
            await undo(t, turns: turns)
        case .retry:
            await retry(t, in: tabId)
        case .steer:
            guard !arg.isEmpty else {
                note("Usage: /steer <message>", in: tabId)
                return
            }
            if sessions[ref]?.isRunning == true {
                await steer(ref, text: arg)
            } else {
                // No turn to steer: desktop keeps the words as the next turn.
                note("No turn is running, so this goes as your next message.", in: tabId)
                await submit(arg, in: tabId, asCommand: false)
            }
        case .title:
            if arg.isEmpty { requestRename(t) } else { await rename(t, to: arg) }
        case .yolo:
            let info = sessions[ref]?.info
            let current = info?.approvalMode ?? (info?.yolo == true ? "off" : "manual")
            let next = current == "off" ? "manual" : "off"
            await setApprovalMode(ref, mode: next)
            if sessions[ref]?.info.approvalMode == next {
                note(next == "off" ? "YOLO is on: commands run without asking." : "YOLO is off: dangerous commands ask first.", in: tabId)
            }
        case .reasoning:
            if arg.isEmpty {
                note("Reasoning effort: \(sessions[ref]?.info.reasoningEffort ?? "the gateway's default").", in: tabId)
            } else if let effort = reasoningLevel(arg, in: tabId), let effort {
                await setReasoning(ref, effort: effort)
                if sessions[ref]?.info.reasoningEffort == effort { note("Reasoning effort: \(effort).", in: tabId) }
            }
        case .agents:
            showRail(.activity)
        case .rollback:
            showRail(.rollback)
        default:
            break
        }
    }

    /// `/btw <question>` (`prompt.btw`) and `/bg <prompt>` (`prompt.background`), as desktop runs
    /// them (`use-prompt-actions/slash.ts:706-800`): the gateway answers a task id at once, the chat
    /// says the task started, and the answer arrives later as its own row (`SideTaskAnswer`). A
    /// gateway without the method (`-32601`) gets the command through `slash.exec`, desktop's
    /// fallback. The usage line needs no session, so a fresh chat is not created for it.
    private func runSideTask(btw: Bool, route: SlashRoute, in tabId: ChatTab.ID) async {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        func stillOwnsTab(_ ref: SessionRef? = nil) -> Bool {
            guard isLifecycleActive(lifecycle), let current = tab(tabId), gateway(current.gatewayId) != nil else {
                return false
            }
            if let ref { return current.ref == ref }
            return true
        }
        let text = route.arg.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else {
            note(btw
                ? "Usage: /btw <question> — answered from a snapshot of this conversation without interrupting it."
                : "Usage: /background <prompt> — the task runs in a separate session and the result appears here when done.",
                in: tabId)
            return
        }
        let ref: SessionRef
        do {
            ref = try await ensureSession(tabId)
        } catch {
            guard stillOwnsTab() else { return }
            lastError = error.hermesMessage
            return
        }
        guard stillOwnsTab(ref) else { return }
        let profile = sessions[ref]?.profile
        do {
            if btw {
                let task = try await client.promptBtw(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile, text: text)
                guard stillOwnsTab(ref) else { return }
                appendNotice(task.isEmpty ? "btw — answering from a conversation snapshot" : "btw \(task) — answering from a conversation snapshot", to: ref)
            } else {
                let task = try await client.promptBackground(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile, text: text)
                guard stillOwnsTab(ref) else { return }
                appendNotice(task.isEmpty
                    ? "Background task started — you can continue chatting; the result will appear here when done."
                    : "Background task \(task) started — you can continue chatting; the result will appear here when done.", to: ref)
            }
        } catch HermesError.Rpc(let code, _) where code == -32601 {
            guard stillOwnsTab(ref) else { return }
            await runOnGateway("\(route.name) \(text)", route: route, in: tabId)
        } catch {
            guard stillOwnsTab(ref) else { return }
            appendNotice("error: \(error.hermesMessage)", kind: .error, to: ref)
        }
    }

    /// The effort `/reasoning <level>` names: `.some(nil)` is the gateway's default (`default`,
    /// a new chat only), `nil` when the argument is not a level (said in the chat).
    private func reasoningLevel(_ arg: String, in tabId: ChatTab.ID) -> String?? {
        let words = arg.lowercased().split(whereSeparator: \.isWhitespace).map(String.init)
        guard let level = words.first else {
            note("Usage: /reasoning <level>: \(ReasoningEffort.levels.joined(separator: ", ")).", in: tabId)
            return nil
        }
        if words.contains("--global") {
            note("/reasoning --global isn't available in this app yet; the model picker sets it for this chat.", in: tabId)
            return nil
        }
        if ["show", "hide", "full", "clamp"].contains(level) {
            note("Reasoning display options aren't available in this app yet.", in: tabId)
            return nil
        }
        if level == "default", tab(tabId)?.ref == nil { return .some(nil) }
        guard ReasoningEffort.levels.contains(level) else {
            note("“\(level)” is not a reasoning level. Choose one of: \(ReasoningEffort.levels.joined(separator: ", ")).", in: tabId)
            return nil
        }
        return .some(level)
    }

    /// Run `command` on the gateway and act on its answer (desktop's `runExec`): `send` and `skill`
    /// results are prompts this client sends, `prefill` goes to the composer, `alias` runs its target.
    private func runOnGateway(_ command: String, route: SlashRoute, in tabId: ChatTab.ID, depth: Int = 0) async {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        func stillOwnsTab(_ ref: SessionRef? = nil) -> Bool {
            guard isLifecycleActive(lifecycle), let current = tab(tabId), gateway(current.gatewayId) != nil else {
                return false
            }
            if let ref { return current.ref == ref }
            return true
        }
        let ref: SessionRef
        do {
            ref = try await ensureSession(tabId)
        } catch {
            guard stillOwnsTab() else { return }
            lastError = error.hermesMessage
            return
        }
        guard stillOwnsTab(ref) else { return }
        do {
            let outcome = try await client.slashExec(gatewayId: ref.gatewayId, sessionId: ref.sessionId,
                                                     profile: sessions[ref]?.profile, command: command)
            guard stillOwnsTab(ref) else { return }
            if let notice = outcome.notice?.trimmingCharacters(in: .whitespacesAndNewlines), !notice.isEmpty,
               ["send", "skill", "prefill"].contains(outcome.kind ?? "") {
                appendNotice(notice, to: ref)
            }
            let message = outcome.message?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            switch outcome.kind {
            case "send", "skill":
                guard !message.isEmpty else {
                    appendNotice("\(route.name): \(outcome.kind == "skill" ? "the skill gave nothing to run" : "nothing to send").", to: ref)
                    return
                }
                // A skill's message is its expanded body, for the model; the chat shows the invocation.
                let display = outcome.kind == "skill" ? (outcome.display ?? command) : nil
                await submit(message, in: tabId, display: display, asCommand: false)
            case "prefill":
                if !message.isEmpty { insertIntoComposer(message, tabId: tabId) }
            case "alias":
                guard let target = outcome.target?.trimmingCharacters(in: CharacterSet(charactersIn: "/ ")), !target.isEmpty,
                      depth < 3 else { return }
                let next = route.arg.isEmpty ? "/\(target)" : "/\(target) \(route.arg)"
                guard let aliased = resolveSlashCommand(text: next, catalog: commands[ref.gatewayId] ?? []) else { return }
                if case .exec(nil) = aliased.surface {
                    await runOnGateway(next, route: aliased, in: tabId, depth: depth + 1)
                } else {
                    await runSlash(next, in: tabId)
                }
            default:
                let body = [outcome.output, outcome.kind == nil ? outcome.message : nil]
                    .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: "\n")
                let warning = outcome.warning.map { "Warning: \($0)\n" } ?? ""
                if route.name == "/usage", !body.isEmpty {
                    // The usage report as its own card (`UsageReport`, `UsageReportCard`).
                    if !warning.isEmpty { appendNotice(warning, kind: .warning, to: ref) }
                    appendUsageReport(body, to: ref)
                } else {
                    appendNotice(warning + (body.isEmpty ? "\(route.name): no output." : body), to: ref)
                }
                if outcome.confirmRequired {
                    appendNotice("Confirm the switch from the model picker.", kind: .warning, to: ref)
                }
            }
        } catch HermesError.Refused(let reason, _) where reason == "permission_denied" && messagingPlatform(for: ref) != nil {
            guard stillOwnsTab(ref) else { return }
            let platform = messagingPlatform(for: ref) ?? "messaging"
            appendNotice("Commands can't run in a \(platform) chat from this app. Send them in \(platform).", kind: .error, to: ref)
        } catch HermesError.Refused(let reason, let message) where reason == "unsupported_command" {
            guard stillOwnsTab(ref) else { return }
            let hint = message == reason ? "" : " \(message)"
            appendNotice("\(route.name) can't run from this app.\(hint)", kind: .error, to: ref)
        } catch {
            guard stillOwnsTab(ref) else { return }
            appendNotice(error.hermesMessage, kind: .error, to: ref)
        }
    }

    /// `/help`: this app's commands and the gateway's offered ones.
    private func helpText(gatewayId: String) -> String {
        let rows = slashHelp(catalog: commands[gatewayId] ?? []).map { row in
            let aliases = row.aliases.isEmpty ? "" : " (\(row.aliases.joined(separator: ", ")))"
            return "\(row.name)\(aliases): \(row.description)"
        }
        return (["Commands:"] + rows).joined(separator: "\n")
    }

    /// A command's answer: in the chat's transcript, or as a notice while the chat has no session.
    private func note(_ text: String, kind: Notice.Kind = .info, in tabId: ChatTab.ID) {
        if let ref = tab(tabId)?.ref, sessions[ref] != nil {
            appendNotice(text, kind: kind, to: ref)
        } else if kind == .error {
            lastError = text
        } else {
            lastNotice = text
        }
    }
}
