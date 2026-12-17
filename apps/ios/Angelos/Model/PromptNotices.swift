import Foundation
import HermesCore

/// A prompt waiting in a chat that is not on screen: the top toast says so, and a
/// tap opens `ref` at the prompt. The open chat's own prompts are answered in their cards.
struct ChatPromptNotice: Equatable, Sendable {
    let notice: PromptNotice
    let ref: SessionRef
    /// The prompt itself, carrying the notice's identity so the toast state expands and announces
    /// once per notice (a newer approval generation is a new one).
    let prompt: ChatPendingPrompt
}

/// A tapped notice's prompt to bring into view once its chat shows: the chat and its card's row.
struct PromptReveal: Equatable, Sendable {
    let ref: SessionRef
    let rowId: String

    init(_ notice: ChatPromptNotice) {
        ref = notice.ref
        rowId = ChatPromptNotices.rowId(notice.prompt)
    }
}

/// The notices for the prompts of every chat the app holds. The core's `PromptNoticeBoard` picks
/// them (chats on screen get none), orders them (newest first), keeps one per prompt across
/// replays and newer generations, and gives each its tone; this only adapts the app's types.
enum ChatPromptNotices {
    /// The board's id for a chat.
    static func chatId(_ ref: SessionRef) -> String {
        "\(ref.gatewayId)\u{1f}\(ref.sessionId)"
    }

    /// The gateway's id for `prompt`, and an approval's generation (§4).
    static func promptId(_ prompt: ChatPendingPrompt) -> (id: String, generation: Int64?) {
        switch prompt.content {
        case .approval(let request): (request.promptId, request.executionGeneration)
        case .clarify(let request): (request.requestId, nil)
        case .secure(let request): (request.requestId, nil)
        }
    }

    /// The row a prompt's card is drawn in (`.id` in the thread).
    static func rowId(_ prompt: ChatPendingPrompt) -> String {
        if case .secure(let request) = prompt.content { return request.id }
        return prompt.id
    }

    /// The notices for `chats` (each chat's open prompts, `ChatPendingPrompts.prompts`) outside
    /// the chats on screen (`visible`), newest first.
    static func notices(
        board: PromptNoticeBoard,
        chats: [(ref: SessionRef, title: String, prompts: [ChatPendingPrompt])],
        visible: Set<SessionRef>
    ) -> [ChatPromptNotice] {
        var open: [OpenChatPrompt] = []
        var lookup: [String: (ref: SessionRef, prompt: ChatPendingPrompt)] = [:]
        for chat in chats {
            let chatKey = Self.chatId(chat.ref)
            for prompt in chat.prompts {
                let (id, generation) = Self.promptId(prompt)
                open.append(OpenChatPrompt(
                    chatId: chatKey, chatTitle: chat.title, promptId: id, kind: prompt.kind,
                    executionGeneration: generation
                ))
                lookup[Self.key(chatKey, id, generation)] = (chat.ref, prompt)
            }
        }
        let shown = visible.map { Self.chatId($0) }
        return board.update(prompts: open, visibleChats: shown).compactMap { notice in
            guard let found = lookup[Self.key(notice.chatId, notice.promptId, notice.executionGeneration)] else {
                return nil
            }
            let prompt = ChatPendingPrompt(
                id: found.prompt.id, identity: notice.identity, kind: notice.kind, content: found.prompt.content
            )
            return ChatPromptNotice(notice: notice, ref: found.ref, prompt: prompt)
        }
    }

    /// Whether the open chat's scroll arrow wears its amber dot:
    /// one of its prompts' cards (`rowId`) is not among the rows on screen.
    static func arrowDot(_ prompts: [ChatPendingPrompt], visibleRows: Set<String>) -> Bool {
        promptArrowDot(prompts: prompts.map {
            PendingPromptItem(kind: $0.kind, inView: visibleRows.contains(rowId($0)))
        })
    }

    private static func key(_ chat: String, _ prompt: String, _ generation: Int64?) -> String {
        "\(chat)\u{1f}\(prompt)\u{1f}\(generation.map(String.init) ?? "-")"
    }
}

extension HermesAppModel {
    /// The notices for every chat with an open prompt (`sessionMarks`, as the needs-you marks read
    /// them; paused gateways left out) outside the chats on screen, newest first. `board` remembers
    /// arrival order between calls.
    func promptNotices(board: PromptNoticeBoard, visible: Set<SessionRef>) -> [ChatPromptNotice] {
        let chats = sessionMarks
            .filter { ref, mark in
                (mark.pendingRequests > 0 || mark.secureInput != nil) && !isGatewayPaused(ref.gatewayId)
            }
            .sorted { ($0.key.gatewayId, $0.key.sessionId) < ($1.key.gatewayId, $1.key.sessionId) }
            .compactMap { ref, mark -> (ref: SessionRef, title: String, prompts: [ChatPendingPrompt])? in
                guard let box = sessionBox(for: ref) else { return nil }
                let prompts = ChatPendingPrompts.prompts(entries: box.entries, secureInputs: box.pendingSecureInputs)
                return prompts.isEmpty ? nil : (ref, mark.title ?? "", prompts)
            }
        return ChatPromptNotices.notices(board: board, chats: chats, visible: visible)
    }
}
