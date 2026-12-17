import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// The top toast only warns about prompts waiting in OTHER chats; the open chat's own
/// prompts are answered in its cards. One test per test vector of the brief, through the app's
/// model (`ChatPromptNotices`, `PromptToastState`) and the core's `PromptNoticeBoard`.
final class PromptNoticesTests: XCTestCase {
    private let deploy = SessionRef(gatewayId: "g1", sessionId: "deploy")
    private let marketing = SessionRef(gatewayId: "g1", sessionId: "marketing")
    private let open = SessionRef(gatewayId: "g1", sessionId: "open")

    private func approval(_ ref: SessionRef, _ id: String, generation: Int64? = 1, occurrence: Int = 0) -> ChatPendingPrompt {
        let req = ApprovalRequest(ref: ref, promptId: id, executionGeneration: generation, occurrence: occurrence,
                                  command: "ls", description: "", choices: ["once", "deny"])
        return ChatPendingPrompt(id: req.id, identity: req.toastIdentity, kind: .approval, content: .approval(req))
    }

    private func clarify(_ ref: SessionRef, _ id: String) -> ChatPendingPrompt {
        let req = ClarifyRequest(ref: ref, requestId: id, questions: [
            ClarifyQuestion(qid: "q1", question: "Which?", choices: ["a", "b"], multiSelect: false),
        ], batch: false)
        return ChatPendingPrompt(id: req.id, identity: "clarify:\(id)", kind: .clarify, content: .clarify(req))
    }

    private func sudo(_ ref: SessionRef, _ id: String) -> ChatPendingPrompt {
        let req = SecureInputRequest(ref: ref, requestId: id, kind: .sudo(command: "apt upgrade"))
        return ChatPendingPrompt(id: req.requestId, identity: "secure:\(id)", kind: .sudo, content: .secure(req))
    }

    private func secret(_ ref: SessionRef, _ id: String) -> ChatPendingPrompt {
        let req = SecureInputRequest(ref: ref, requestId: id, kind: .secret(envVar: "API_KEY", prompt: "Key"))
        return ChatPendingPrompt(id: req.requestId, identity: "secure:\(id)", kind: .secret, content: .secure(req))
    }

    private func chat(_ ref: SessionRef, _ title: String, _ prompts: [ChatPendingPrompt])
        -> (ref: SessionRef, title: String, prompts: [ChatPendingPrompt]) {
        (ref, title, prompts)
    }

    /// 1. A prompt in the visible chat: no notice (its card answers it).
    func testPromptInVisibleChatHasNoNotice() {
        let board = PromptNoticeBoard()
        let notices = ChatPromptNotices.notices(board: board, chats: [chat(open, "Open", [approval(open, "p1")])], visible: [open])
        XCTAssertTrue(notices.isEmpty)
        var state = PromptToastState()
        state.sync(prompts: notices.map(\.prompt), now: 0, reduceMotion: true)
        XCTAssertFalse(state.isShown)
    }

    /// 2. A prompt in another chat: one notice of its kind and tone; Open targets that chat and
    /// that prompt's card.
    func testPromptInOtherChatTargetsThatChatAndPrompt() throws {
        let board = PromptNoticeBoard()
        let prompt = approval(deploy, "p1", generation: 3)
        let notices = ChatPromptNotices.notices(board: board, chats: [chat(deploy, "Deploy chat", [prompt])], visible: [open])
        let notice = try XCTUnwrap(notices.first)
        XCTAssertEqual(notices.count, 1)
        XCTAssertEqual(notice.ref, deploy)
        XCTAssertEqual(notice.notice.title, "Approval needed · Deploy chat")
        XCTAssertEqual(notice.notice.tone, .warning)
        XCTAssertEqual(notice.notice.executionGeneration, 3)
        let reveal = PromptReveal(notice)
        XCTAssertEqual(reveal.ref, deploy)
        XCTAssertEqual(reveal.rowId, prompt.id)
        // A sudo card's row is the request's own row id.
        let sudoNotice = try XCTUnwrap(ChatPromptNotices.notices(
            board: board, chats: [chat(marketing, "Marketing", [sudo(marketing, "s1")])], visible: []
        ).first)
        XCTAssertEqual(PromptReveal(sudoNotice).rowId, "secure-s1")

        var state = PromptToastState()
        let announced = state.sync(prompts: notices.map(\.prompt), now: 0, reduceMotion: true)
        XCTAssertNotNil(announced, "a new notice is announced once")
        XCTAssertEqual(state.activePrompt?.identity, notice.notice.identity)
    }

    /// 3. Two prompts in two other chats: "2 waiting", newest first, no duplicates on replay.
    func testTwoOtherChatsStackNewestFirstWithoutDuplicates() throws {
        let board = PromptNoticeBoard()
        _ = ChatPromptNotices.notices(board: board, chats: [chat(deploy, "Deploy", [approval(deploy, "p1")])], visible: [open])
        let chats = [chat(deploy, "Deploy", [approval(deploy, "p1")]), chat(marketing, "Marketing", [clarify(marketing, "c1")])]
        let both = ChatPromptNotices.notices(board: board, chats: chats, visible: [open])
        XCTAssertEqual(both.map(\.ref), [marketing, deploy])
        let toast = try XCTUnwrap(promptToast(prompts: both.map(\.prompt.kind), minimised: false))
        XCTAssertEqual(toast.count, 2)
        XCTAssertEqual(promptNoticePillWords(toast: toast, title: both[0].notice.title), "2 waiting for you")
        // A replay lists the prompts again, twice: still two, same order and identities.
        let replay = ChatPromptNotices.notices(board: board, chats: chats + chats.reversed(), visible: [open])
        XCTAssertEqual(replay.map(\.notice.identity), both.map(\.notice.identity))
    }

    /// 4. Settled, answered elsewhere or stale: the notice leaves.
    func testSettledPromptLeavesTheNotices() {
        let board = PromptNoticeBoard()
        var state = PromptToastState()
        let first = ChatPromptNotices.notices(board: board, chats: [chat(deploy, "Deploy", [approval(deploy, "p1")])], visible: [])
        state.sync(prompts: first.map(\.prompt), now: 0, reduceMotion: true)
        XCTAssertTrue(state.isShown)
        let after = ChatPromptNotices.notices(board: board, chats: [], visible: [])
        XCTAssertTrue(after.isEmpty)
        state.sync(prompts: after.map(\.prompt), now: 1, reduceMotion: true)
        XCTAssertFalse(state.isShown)
    }

    /// 5. Switching to the chat a notice names removes the notice; its card shows there.
    func testSwitchingToTheNoticesChatRemovesIt() {
        let board = PromptNoticeBoard()
        let chats = [chat(deploy, "Deploy", [approval(deploy, "p1")]), chat(marketing, "Marketing", [clarify(marketing, "c1")])]
        XCTAssertEqual(ChatPromptNotices.notices(board: board, chats: chats, visible: [open]).count, 2)
        XCTAssertEqual(ChatPromptNotices.notices(board: board, chats: chats, visible: [marketing]).map(\.ref), [deploy])
    }

    /// 6. A chat in the other (iPad split) pane is on screen too: no notice.
    func testChatInTheSplitPaneGetsNoNotice() {
        let board = PromptNoticeBoard()
        let chats = [chat(deploy, "Deploy", [approval(deploy, "p1")]), chat(marketing, "Marketing", [secret(marketing, "k1")])]
        XCTAssertTrue(ChatPromptNotices.notices(board: board, chats: chats, visible: [deploy, marketing]).isEmpty)
    }

    /// 7. The open chat's own prompt out of view dots the scroll arrow; in view, no dot.
    func testArrowDotFollowsTheOwnPromptsVisibility() {
        let prompts = [approval(open, "p1"), sudo(open, "s1")]
        XCTAssertTrue(ChatPromptNotices.arrowDot(prompts, visibleRows: []))
        XCTAssertTrue(ChatPromptNotices.arrowDot(prompts, visibleRows: [prompts[0].id]))
        XCTAssertFalse(ChatPromptNotices.arrowDot(prompts, visibleRows: [prompts[0].id, "secure-s1"]))
        XCTAssertFalse(ChatPromptNotices.arrowDot([], visibleRows: []))
    }

    /// 8. An approval replaced by a newer generation: one notice, the new one, announced again.
    func testNewerApprovalGenerationIsOneNotice() throws {
        let board = PromptNoticeBoard()
        var state = PromptToastState()
        let first = ChatPromptNotices.notices(board: board, chats: [chat(deploy, "Deploy", [approval(deploy, "p1", generation: 1)])], visible: [])
        state.sync(prompts: first.map(\.prompt), now: 0, reduceMotion: true)
        let both = [approval(deploy, "p1", generation: 1), approval(deploy, "p1", generation: 2, occurrence: 1)]
        let next = ChatPromptNotices.notices(board: board, chats: [chat(deploy, "Deploy", both)], visible: [])
        XCTAssertEqual(next.count, 1)
        let notice = try XCTUnwrap(next.first)
        XCTAssertEqual(notice.notice.executionGeneration, 2)
        guard case .approval(let request) = notice.prompt.content else { return XCTFail("approval") }
        XCTAssertEqual(request.executionGeneration, 2, "Open targets the request the notice names")
        XCTAssertNotEqual(notice.prompt.identity, first[0].prompt.identity)
        XCTAssertNotNil(state.sync(prompts: next.map(\.prompt), now: 1, reduceMotion: true))
    }

    /// 9. Sudo / secret DANGER, approval WARNING, a question neutral.
    func testEachKindHasItsTone() {
        let board = PromptNoticeBoard()
        let notices = ChatPromptNotices.notices(board: board, chats: [
            chat(deploy, "A", [approval(deploy, "p1"), clarify(deploy, "c1"), sudo(deploy, "s1"), secret(deploy, "k1")]),
        ], visible: [])
        let tones = Dictionary(uniqueKeysWithValues: notices.map { ($0.notice.kind, $0.notice.tone) })
        XCTAssertEqual(tones[.approval], .warning)
        XCTAssertEqual(tones[.clarify], .neutral)
        XCTAssertEqual(tones[.sudo], .danger)
        XCTAssertEqual(tones[.secret], .danger)
    }

    /// Opening a chat from a notice suspends auto-follow until the prompt row is visible, and only
    /// resumes following when the revealed prompt is at the bottom.
    func testPromptRevealSuspendsAutoFollowAndOnlyResumesAtBottom() {
        var awayFromBottom = ChatScrollState()
        awayFromBottom.beginPromptReveal()
        XCTAssertTrue(awayFromBottom.revealingPrompt)
        XCTAssertFalse(awayFromBottom.follows)
        XCTAssertEqual(awayFromBottom.updateScrollGeometry(viewportHeight: 700, contentHeight: 2400, settled: true), .none)
        awayFromBottom.finishPromptReveal(atBottom: false)
        XCTAssertFalse(awayFromBottom.revealingPrompt)
        XCTAssertFalse(awayFromBottom.follows)
        XCTAssertEqual(awayFromBottom.updateScrollGeometry(viewportHeight: 700, contentHeight: 2600, settled: true), .none)

        var atBottom = ChatScrollState()
        atBottom.beginPromptReveal()
        atBottom.finishPromptReveal(atBottom: true)
        XCTAssertFalse(atBottom.revealingPrompt)
        XCTAssertTrue(atBottom.follows)
        XCTAssertEqual(atBottom.updateScrollGeometry(viewportHeight: 700, contentHeight: 2600, settled: true), .bottom)
    }
}
