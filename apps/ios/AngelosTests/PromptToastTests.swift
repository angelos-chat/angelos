import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Pure model tests for the top prompt toast: every shared spec vector, entry/expand/swap
/// visibility gating (including Reduce Motion fade entry, expand-from-pill, and preserving
/// deadlines across minimise), same-id generation arrivals, shared prompt arrival order, height
/// budget & compact fallback, minimised pill clearance, swipe-up threshold, hardware keyboard &
/// text-field `onSubmit` repeat/visibility gating, and clarify draft actions.
final class PromptToastTests: XCTestCase {
    private let ref = SessionRef(gatewayId: "g1", sessionId: "s1")

    private func approval(
        id: String,
        generation: Int64? = 1,
        occurrence: Int = 0,
        arrivalOrder: UInt64 = 0,
        command: String = "rm -rf build",
        choices: [String] = ["once", "session", "deny"]
    ) -> ChatPendingPrompt {
        let req = ApprovalRequest(
            ref: ref,
            promptId: id,
            executionGeneration: generation,
            occurrence: occurrence,
            arrivalOrder: arrivalOrder,
            command: command,
            description: "Clean build directory",
            choices: choices
        )
        return ChatPendingPrompt(id: req.id, identity: req.toastIdentity, kind: .approval, content: .approval(req))
    }

    private func clarify(
        id: String,
        questions: [ClarifyQuestion]? = nil,
        batch: Bool = false,
        arrivalOrder: UInt64 = 0
    ) -> ChatPendingPrompt {
        let qs = questions ?? [ClarifyQuestion(qid: "q1", question: "Which branch?", choices: ["main", "develop"], multiSelect: false)]
        let req = ClarifyRequest(ref: ref, requestId: id, questions: qs, batch: batch, arrivalOrder: arrivalOrder)
        return ChatPendingPrompt(id: req.id, identity: "clarify:\(id)", kind: .clarify, content: .clarify(req))
    }

    private func sudo(id: String, arrivalOrder: UInt64 = 0) -> ChatPendingPrompt {
        let req = SecureInputRequest(ref: ref, requestId: id, kind: .sudo(command: "apt upgrade"), arrivalOrder: arrivalOrder)
        return ChatPendingPrompt(id: req.requestId, identity: "secure:\(id)", kind: .sudo, content: .secure(req))
    }

    private func secret(id: String, arrivalOrder: UInt64 = 0) -> ChatPendingPrompt {
        let req = SecureInputRequest(ref: ref, requestId: id, kind: .secret(envVar: "API_KEY", prompt: "Enter key"), arrivalOrder: arrivalOrder)
        return ChatPendingPrompt(id: req.requestId, identity: "secure:\(id)", kind: .secret, content: .secure(req))
    }

    // MARK: Spec test vectors

    func testSpecPromptToastVectors() throws {
        // [] | false -> None
        XCTAssertNil(ChatPendingPrompts.toast([], minimised: false))

        // [Approval] | false -> kind Approval, target 0, count 1, minimised false; count words None; pill "Approval needed"
        let v1 = try XCTUnwrap(ChatPendingPrompts.toast([approval(id: "a1")], minimised: false))
        XCTAssertEqual(v1.toast.kind, .approval)
        XCTAssertEqual(v1.toast.target, 0)
        XCTAssertEqual(v1.toast.count, 1)
        XCTAssertFalse(v1.toast.minimised)
        XCTAssertNil(ChatPendingPrompts.countWords(v1.toast))
        XCTAssertEqual(ChatPendingPrompts.pillWords(v1.toast), "Approval needed")
        XCTAssertEqual(ChatPendingPrompts.title(.approval), "Approval needed")

        // [Clarify, Approval, Sudo] | false -> kind Clarify, target 0, count 3; count words "1 of 3"; pill "3 waiting for you"
        let v2 = try XCTUnwrap(ChatPendingPrompts.toast([clarify(id: "c1"), approval(id: "a1"), sudo(id: "s1")], minimised: false))
        XCTAssertEqual(v2.toast.kind, .clarify)
        XCTAssertEqual(v2.toast.target, 0)
        XCTAssertEqual(v2.toast.count, 3)
        XCTAssertFalse(v2.toast.minimised)
        XCTAssertEqual(ChatPendingPrompts.countWords(v2.toast), "1 of 3")
        XCTAssertEqual(ChatPendingPrompts.pillWords(v2.toast), "3 waiting for you")
        XCTAssertEqual(ChatPendingPrompts.title(.clarify), "Hermes asked a question")

        // [Sudo] | true -> kind Sudo, count 1, minimised true; pill "Password requested"
        let v3 = try XCTUnwrap(ChatPendingPrompts.toast([sudo(id: "s1")], minimised: true))
        XCTAssertEqual(v3.toast.kind, .sudo)
        XCTAssertEqual(v3.toast.target, 0)
        XCTAssertEqual(v3.toast.count, 1)
        XCTAssertTrue(v3.toast.minimised)
        XCTAssertNil(ChatPendingPrompts.countWords(v3.toast))
        XCTAssertEqual(ChatPendingPrompts.pillWords(v3.toast), "Password requested")
        XCTAssertEqual(ChatPendingPrompts.title(.sudo), "Password requested")

        // [Secret, Clarify] | true -> kind Secret, target 0, count 2, minimised true; pill "2 waiting for you"
        let v4 = try XCTUnwrap(ChatPendingPrompts.toast([secret(id: "k1"), clarify(id: "c1")], minimised: true))
        XCTAssertEqual(v4.toast.kind, .secret)
        XCTAssertEqual(v4.toast.target, 0)
        XCTAssertEqual(v4.toast.count, 2)
        XCTAssertTrue(v4.toast.minimised)
        XCTAssertEqual(ChatPendingPrompts.countWords(v4.toast), "1 of 2")
        XCTAssertEqual(ChatPendingPrompts.pillWords(v4.toast), "2 waiting for you")
        XCTAssertEqual(ChatPendingPrompts.title(.secret), "Credential requested")
    }

    func testSpecMinimisedAfterVectors() {
        XCTAssertFalse(ChatPendingPrompts.minimisedAfter(previousCount: 1, count: 2, minimised: true))
        XCTAssertTrue(ChatPendingPrompts.minimisedAfter(previousCount: 2, count: 1, minimised: true))
        XCTAssertTrue(ChatPendingPrompts.minimisedAfter(previousCount: 2, count: 2, minimised: true))
        XCTAssertFalse(ChatPendingPrompts.minimisedAfter(previousCount: 0, count: 1, minimised: true))
        XCTAssertFalse(ChatPendingPrompts.minimisedAfter(previousCount: 3, count: 3, minimised: false))
    }

    // MARK: Entry, expand & swap visibility gating

    func testEntryGateBlocksAnsweringUntilMoveFinishesAndAnnouncesOnce() {
        var state = PromptToastState()
        let p1 = approval(id: "a1")

        XCTAssertNil(state.sync(prompts: [], now: 10.0, reduceMotion: false))
        XCTAssertFalse(state.isShown)
        XCTAssertFalse(state.canAnswer)

        let announced = state.sync(prompts: [p1], now: 10.0, reduceMotion: false)
        XCTAssertEqual(announced, "Approval needed")
        XCTAssertTrue(state.isShown)
        XCTAssertFalse(state.canAnswer, "answering is blocked while sliding in")
        XCTAssertFalse(state.canAnswer(identity: p1.identity))
        XCTAssertEqual(state.gateDeadline ?? 0, 10.0 + MotionTokens.move, accuracy: 1e-9)

        // Mid-entry: still blocked, no duplicate announcement.
        XCTAssertNil(state.sync(prompts: [p1], now: 10.21, reduceMotion: false))
        XCTAssertFalse(state.canAnswer)

        // Entry settles at +420 ms: now answerable.
        state.settle(at: 10.0 + MotionTokens.move)
        XCTAssertTrue(state.canAnswer)
        XCTAssertTrue(state.canAnswer(identity: p1.identity))
        XCTAssertFalse(state.canAnswer(identity: "other"))

        // Last prompt settles: hides and resets announcement tracking.
        XCTAssertNil(state.sync(prompts: [], now: 11.0, reduceMotion: false))
        XCTAssertFalse(state.isShown)
        XCTAssertFalse(state.canAnswer)
        XCTAssertEqual(state.sync(prompts: [p1], now: 12.0, reduceMotion: false), "Approval needed")
    }

    func testReduceMotionGatesEntryFadeButSwapsInstantlyWithoutOutgoingBody() {
        var state = PromptToastState()
        let p1 = approval(id: "old")
        let p2 = approval(id: "new")

        // Reduce Motion entry fades over MotionTokens.reducedFade (150 ms): blocked until fade finishes.
        _ = state.sync(prompts: [p1, p2], now: 1.0, reduceMotion: true)
        XCTAssertFalse(state.canAnswer, "Reduce Motion entry fade must gate answering until visible")
        XCTAssertEqual(state.gateDeadline ?? 0, 1.0 + MotionTokens.reducedFade, accuracy: 1e-9)
        state.settle(at: 1.0 + MotionTokens.reducedFade / 2)
        XCTAssertFalse(state.canAnswer)
        state.settle(at: 1.0 + MotionTokens.reducedFade)
        XCTAssertTrue(state.canAnswer(identity: p1.identity))

        // Reduce Motion in-place swap is instantaneous.
        _ = state.sync(prompts: [p2], now: 2.0, reduceMotion: true)
        XCTAssertFalse(state.isSwapping)
        XCTAssertTrue(state.canAnswer(identity: p2.identity))
        XCTAssertFalse(state.canAnswer(identity: p1.identity))

        // Flipping Reduce Motion ON mid-normal-swap unlocks only the visible prompt.
        var midSwap = PromptToastState()
        _ = midSwap.sync(prompts: [p1, p2], now: 0.0, reduceMotion: false)
        midSwap.settle(at: MotionTokens.move)
        _ = midSwap.sync(prompts: [p2], now: 1.0, reduceMotion: false)
        XCTAssertTrue(midSwap.isSwapping)
        XCTAssertFalse(midSwap.canAnswer)
        _ = midSwap.sync(prompts: [p2], now: 1.05, reduceMotion: true)
        XCTAssertFalse(midSwap.isSwapping)
        XCTAssertTrue(midSwap.canAnswer(identity: p2.identity))
        XCTAssertFalse(midSwap.canAnswer(identity: p1.identity))
    }

    func testExpandFromPillGatesAnsweringUntilExpandFinishes() {
        for reduceMotion in [false, true] {
            var state = PromptToastState()
            let p1 = approval(id: "a1")
            let expectedDuration = reduceMotion ? MotionTokens.reducedFade : MotionTokens.move

            _ = state.sync(prompts: [p1], now: 0.0, reduceMotion: reduceMotion)
            state.settle(at: expectedDuration)
            XCTAssertTrue(state.canAnswer(identity: p1.identity))

            state.minimise()
            XCTAssertTrue(state.minimised)
            XCTAssertFalse(state.canAnswer)

            // Expanding animates pill -> card: answering stays gated until completion.
            let tExpand = 5.0
            state.expand(at: tExpand, reduceMotion: reduceMotion)
            XCTAssertFalse(state.minimised)
            XCTAssertFalse(state.canAnswer, "expanding from pill must gate answering while animating")
            XCTAssertEqual(state.gateDeadline ?? 0, tExpand + expectedDuration, accuracy: 1e-9)

            state.settle(at: tExpand + expectedDuration / 2)
            XCTAssertFalse(state.canAnswer)

            state.settle(at: tExpand + expectedDuration)
            XCTAssertTrue(state.canAnswer(identity: p1.identity))

            // Calling expand when already expanded is a no-op and does not re-gate.
            state.expand(at: 10.0, reduceMotion: reduceMotion)
            XCTAssertTrue(state.canAnswer(identity: p1.identity))
        }
    }

    func testMinimisingDuringSwapPreservesDeadlineSoReExpandingCannotBypassIt() {
        var state = PromptToastState()
        let p1 = approval(id: "a1")
        let p2 = approval(id: "a2")

        _ = state.sync(prompts: [p1, p2], now: 0.0, reduceMotion: false)
        state.settle(at: MotionTokens.move)

        // Start a 220 ms swap at t = 1.0 -> deadline is 1.22.
        _ = state.sync(prompts: [p2], now: 1.0, reduceMotion: false)
        XCTAssertTrue(state.isSwapping)
        XCTAssertFalse(state.canAnswer)

        // Minimising at t = 1.02 must preserve the 1.22 deadline.
        state.minimise()
        XCTAssertTrue(state.minimised)
        XCTAssertEqual(state.gateDeadline ?? 0, 1.0 + MotionTokens.quick, accuracy: 1e-9)

        // Even an immediate (duration 0) re-expand at t = 1.05 cannot bypass the 1.22 swap deadline.
        state.expand(at: 1.05, reduceMotion: false, duration: 0)
        XCTAssertFalse(state.minimised)
        XCTAssertFalse(state.canAnswer, "re-expanding must not bypass the outstanding swap deadline")
        XCTAssertEqual(state.gateDeadline ?? 0, 1.0 + MotionTokens.quick, accuracy: 1e-9)

        state.settle(at: 1.21)
        XCTAssertFalse(state.canAnswer)
        state.settle(at: 1.22)
        XCTAssertTrue(state.canAnswer(identity: p2.identity))
    }

    func testInPlaceSwapGatesAnsweringUntilQuickFinishes() {
        var state = PromptToastState()
        let p1 = approval(id: "a1", command: "rm -rf a")
        let p2 = approval(id: "a2", command: "rm -rf b")

        // Enter and settle with two prompts.
        _ = state.sync(prompts: [p1, p2], now: 1.0, reduceMotion: false)
        state.settle(at: 1.0 + MotionTokens.move)
        XCTAssertTrue(state.canAnswer(identity: p1.identity))
        XCTAssertFalse(state.canAnswer(identity: p2.identity))

        // Prompt 1 settled -> prompt 2 swaps in place without re-entering.
        let tSwap = 2.0
        let announced = state.sync(prompts: [p2], now: tSwap, reduceMotion: false)
        XCTAssertEqual(announced, "Approval needed")
        XCTAssertTrue(state.isSwapping)
        XCTAssertEqual(state.activePrompt, p2)
        XCTAssertFalse(state.canAnswer, "incoming notice must not be openable during swap gate")
        XCTAssertFalse(state.canAnswer(identity: p2.identity))

        // Mid-swap at +110 ms: still gated.
        let mid = tSwap + MotionTokens.quick / 2
        state.settle(at: mid)
        XCTAssertFalse(state.canAnswer)

        // Swap completes at +220 ms: incoming openable.
        state.settle(at: tSwap + MotionTokens.quick)
        XCTAssertFalse(state.isSwapping)
        XCTAssertTrue(state.canAnswer(identity: p2.identity))
    }

    func testSwapDuringEntryDoesNotUnlockBeforeEntryCompletes() {
        var state = PromptToastState()
        let p1 = approval(id: "a1")
        let p2 = clarify(id: "c1")

        _ = state.sync(prompts: [p1, p2], now: 10.0, reduceMotion: false)
        // Swap at +100 ms while entry (until 10.42) is still running.
        _ = state.sync(prompts: [p2], now: 10.10, reduceMotion: false)
        XCTAssertEqual(state.gateDeadline ?? 0, 10.42, accuracy: 1e-6)
        state.settle(at: 10.35)
        XCTAssertFalse(state.canAnswer)
        state.settle(at: 10.42)
        XCTAssertTrue(state.canAnswer(identity: p2.identity))
    }

    func testSamePromptIdNewGenerationReExpandsSwapsAndAnnounces() {
        var state = PromptToastState()
        let gen1 = approval(id: "ap-1", generation: 1, occurrence: 0, command: "cmd v1")
        let gen2 = approval(id: "ap-1", generation: 2, occurrence: 1, command: "cmd v2")

        XCTAssertEqual(state.sync(prompts: [gen1], now: 0.0, reduceMotion: true), "Approval needed")
        state.settle(at: MotionTokens.reducedFade)
        state.minimise()
        XCTAssertTrue(state.minimised)
        XCTAssertFalse(state.canAnswer)

        // Steady sync keeps it minimised and does not re-announce.
        XCTAssertNil(state.sync(prompts: [gen1], now: 0.5, reduceMotion: true))
        XCTAssertTrue(state.minimised)

        // Replacement with same promptId but new generation at unchanged count = 1 re-expands,
        // gates the expand fade, and announces once.
        XCTAssertEqual(state.sync(prompts: [gen2], now: 1.0, reduceMotion: true), "Approval needed")
        XCTAssertFalse(state.minimised)
        XCTAssertEqual(state.activePrompt, gen2)
        XCTAssertFalse(state.canAnswer, "re-expanding from pill gates until expand fade finishes")
        state.settle(at: 1.0 + MotionTokens.reducedFade)
        XCTAssertTrue(state.canAnswer(identity: gen2.identity))
    }

    func testCompactChatStartsMinimisedStaysMinimisedOnArrivalAndAllowsExpand() {
        var state = PromptToastState()
        let p1 = approval(id: "a1")
        let p2 = clarify(id: "c1")

        // Compact phone chat open: fresh notice starts minimised as pill and still announces once.
        XCTAssertEqual(state.sync(prompts: [p1], now: 0.0, reduceMotion: true, preferMinimised: true), "Approval needed")
        XCTAssertTrue(state.minimised)
        XCTAssertEqual(state.activeToast?.minimised, true)

        // A second prompt arriving does not re-expand over the header.
        XCTAssertEqual(state.sync(prompts: [p2, p1], now: 1.0, reduceMotion: true, preferMinimised: true), "Hermes asked a question")
        XCTAssertTrue(state.minimised)

        // The user can still expand manually.
        state.expand(at: 2.0, reduceMotion: true)
        XCTAssertFalse(state.minimised)
        state.settle(at: 2.0 + MotionTokens.reducedFade)
        XCTAssertTrue(state.canAnswer(identity: p2.identity))

        // Entering a compact chat from the list while expanded collapses to the pill.
        var fromList = PromptToastState()
        _ = fromList.sync(prompts: [p1], now: 0.0, reduceMotion: true, preferMinimised: false)
        XCTAssertFalse(fromList.minimised)
        _ = fromList.sync(prompts: [p1], now: 1.0, reduceMotion: true, preferMinimised: true)
        XCTAssertTrue(fromList.minimised)
    }

    // MARK: Shared arrival order across all four prompt kinds

    func testSharedPromptArrivalOrderAcrossAllFourKinds() {
        var session = SessionState(ref: ref, profile: "default")
        // Sudo arrives first, then approval, then clarify, then secret.
        session.apply(.sudoRequested(prompt: SudoPrompt(requestId: "su-1", command: "sudo apt update", replayed: false)))
        session.apply(.approvalRequested(prompt: ApprovalPrompt(
            promptId: "ap-1", executionGeneration: 1, command: "rm -rf tmp", description: "", choices: ["once", "deny"], replayed: false
        )))
        session.apply(.clarifyRequested(prompt: ClarifyPrompt(
            requestId: "cl-1",
            questions: [ClarifyQuestion(qid: "q1", question: "Env?", choices: ["dev", "prod"], multiSelect: false)],
            batch: false, answers: [:], replayed: false
        )))
        session.apply(.secretRequested(prompt: SecretPrompt(requestId: "sec-1", envVar: "API_KEY", prompt: "Key", replayed: false)))

        let ordered = ChatPendingPrompts.prompts(entries: session.entries, secureInputs: session.secureInputs)
        XCTAssertEqual(ordered.map(\.kind), [.sudo, .approval, .clarify, .secret], "oldest prompt first across all four kinds")
        XCTAssertEqual(ordered.map(\.id), ["su-1", "approval-ap-1", "clarify-cl-1", "sec-1"])
    }

    // MARK: Layout, pill clearance, lips, swipe gesture & keyboard

    func testLipsPillClearanceAndSwipe() {
        XCTAssertEqual([0, 1, 2, 3, 7].map(PromptToastState.lipCount), [0, 0, 1, 2, 2])

        // Minimised pill never eats into Back / trailing toolbar clearance on narrow widths.
        let phoneWide = PromptToastState.minimisedPillLayout(containerWidth: 393, isPhone: true)
        XCTAssertFalse(phoneWide.compact)
        XCTAssertEqual(phoneWide.maxWidth, 201)

        let phoneNarrow = PromptToastState.minimisedPillLayout(containerWidth: 320, isPhone: true)
        XCTAssertTrue(phoneNarrow.compact)
        XCTAssertEqual(phoneNarrow.maxWidth, 128)
        XCTAssertLessThanOrEqual(phoneNarrow.maxWidth + PromptToastState.pillToolbarClearancePhone * 2, 320)

        let phoneVeryNarrow = PromptToastState.minimisedPillLayout(containerWidth: 280, isPhone: true)
        XCTAssertTrue(phoneVeryNarrow.compact)
        XCTAssertEqual(phoneVeryNarrow.maxWidth, 88)
        XCTAssertLessThanOrEqual(phoneVeryNarrow.maxWidth + PromptToastState.pillToolbarClearancePhone * 2, 280)

        let padNarrow = PromptToastState.minimisedPillLayout(containerWidth: 320, isPhone: false)
        XCTAssertTrue(padNarrow.compact)
        XCTAssertEqual(padNarrow.maxWidth, 96)
        XCTAssertLessThanOrEqual(padNarrow.maxWidth + PromptToastState.pillToolbarClearancePad * 2, 320)

        let padWide = PromptToastState.minimisedPillLayout(containerWidth: 820, isPhone: false)
        XCTAssertFalse(padWide.compact)
        XCTAssertEqual(padWide.maxWidth, 560)

        XCTAssertTrue(PromptToastState.shouldMinimiseDrag(translationX: 4, translationY: -40, predictedEndTranslationY: -45))
        XCTAssertTrue(PromptToastState.shouldMinimiseDrag(translationX: 0, translationY: -18, predictedEndTranslationY: -80))
        XCTAssertFalse(PromptToastState.shouldMinimiseDrag(translationX: 0, translationY: -20, predictedEndTranslationY: -30))
        XCTAssertFalse(PromptToastState.shouldMinimiseDrag(translationX: 0, translationY: 50, predictedEndTranslationY: 80))
        XCTAssertFalse(PromptToastState.shouldMinimiseDrag(translationX: -60, translationY: -40, predictedEndTranslationY: -90))
    }

    func testHardwareKeyboardRespectsRepeatAndFocus() {
        XCTAssertEqual(PromptToastState.interpretKey(key: "enter", hasModifiers: false, isRepeat: false, containerFocused: true), .primary)
        XCTAssertEqual(PromptToastState.interpretKey(key: "escape", hasModifiers: false, isRepeat: false, containerFocused: true), .minimise)
        XCTAssertNil(PromptToastState.interpretKey(key: "1", hasModifiers: false, isRepeat: false, containerFocused: true))
        XCTAssertNil(PromptToastState.interpretKey(key: " ", hasModifiers: false, isRepeat: false, containerFocused: true))

        // Held / repeated keypresses never open or minimise.
        XCTAssertNil(PromptToastState.interpretKey(key: "enter", hasModifiers: false, isRepeat: true, containerFocused: true))
        XCTAssertNil(PromptToastState.interpretKey(key: "escape", hasModifiers: false, isRepeat: true, containerFocused: true))

        // Child button focused: Return does not double-fire Primary; Escape still minimises.
        XCTAssertNil(PromptToastState.interpretKey(key: "enter", hasModifiers: false, isRepeat: false, containerFocused: false))
        XCTAssertEqual(PromptToastState.interpretKey(key: "escape", hasModifiers: false, isRepeat: false, containerFocused: false), .minimise)

        // Modified shortcuts ignored.
        XCTAssertNil(PromptToastState.interpretKey(key: "enter", hasModifiers: true, isRepeat: false, containerFocused: true))
        XCTAssertNil(PromptToastState.interpretKey(key: "escape", hasModifiers: true, isRepeat: false, containerFocused: true))
    }

    // MARK: Clarify draft helpers

    func testClarifyDraftQuickPickOtherAndBatch() {
        let q1 = ClarifyQuestion(qid: "q1", question: "Branch?", choices: ["main", "develop"], multiSelect: false)
        let quickReq = ClarifyRequest(ref: ref, requestId: "c1", questions: [q1], batch: false)
        var draft = ClarifyDraft()
        XCTAssertEqual(draft.pick(question: q1, choice: "main", in: quickReq), .submit(["q1": "main"]))

        var otherDraft = ClarifyDraft()
        otherDraft.toggleOther(question: q1)
        XCTAssertFalse(otherDraft.isComplete(for: quickReq))
        otherDraft.texts["q1"] = "release"
        XCTAssertTrue(otherDraft.isComplete(for: quickReq))
        XCTAssertEqual(otherDraft.answers(for: quickReq), ["q1": "release"])

        let multi = ClarifyQuestion(qid: "m1", question: "Tags?", choices: ["a", "b"], multiSelect: true)
        let batchReq = ClarifyRequest(ref: ref, requestId: "c2", questions: [q1, multi], batch: true)
        var batchDraft = ClarifyDraft()
        XCTAssertEqual(batchDraft.pick(question: q1, choice: "develop", in: batchReq), .lock(questionId: "q1", answer: "develop"))
        XCTAssertEqual(batchDraft.pick(question: multi, choice: "b", in: batchReq), .none)
        XCTAssertEqual(batchDraft.pick(question: multi, choice: "a", in: batchReq), .none)
        XCTAssertEqual(batchDraft.answers(for: batchReq), ["q1": "develop", "m1": "a, b"])
    }
}

/// End-to-end `@MainActor` model tests for generation safety, late approval completion, stale
/// generation rejection, generation-aware notification dedupe, and Clarify in-flight guards.
@MainActor
final class PromptToastSessionTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var deliverer: ToastTestNotificationDeliverer!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-prompt-toast-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        deliverer = ToastTestNotificationDeliverer()
        model = HermesAppModel(
            manager: try MultiGatewayManager(configDir: configDir.path),
            client: fake,
            defaults: defaults,
            notifications: deliverer
        )
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }

    private func connectAndOpen(_ sessionId: String = "s1") async throws -> SessionRef {
        try model.addGateway(GatewayConfig(
            id: "g1", name: "Work", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: true, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("connected") { model.isConnected("g1") }
        let ref = SessionRef(gatewayId: "g1", sessionId: sessionId)
        model.openSession(gatewayId: "g1", sessionId: sessionId, profile: "default", title: "Chat")
        await eventually("loaded") { model.sessions[ref]?.historyLoaded == true }
        return ref
    }

    func testStaleGenerationRejectedAndNewGenerationReExpandsAndNotifies() async throws {
        let ref = try await connectAndOpen("s1")
        model.setAppActive(false)
        var toast = PromptToastState()
        let baselineEntryCount = model.sessions[ref]?.entries.count ?? 0

        func approvals() -> [ApprovalRequest] {
            (model.sessions[ref]?.entries ?? []).compactMap { entry in
                if case .approval(let a) = entry { return a }
                return nil
            }
        }

        // Generation 2 arrives.
        model.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "ap-1", executionGeneration: 2, command: "cmd v2", description: "", choices: ["once", "deny"], replayed: false
        ))))
        XCTAssertEqual(model.sessions[ref]?.entries.count, baselineEntryCount + 1)
        XCTAssertEqual(approvals().map(\.executionGeneration), [2])
        XCTAssertEqual(deliverer.delivered.count, 1)
        let prompts1 = ChatPendingPrompts.prompts(entries: model.sessions[ref]?.entries ?? [], secureInputs: [])
        XCTAssertEqual(toast.sync(prompts: prompts1, now: 0, reduceMotion: true), "Approval needed")
        toast.settle(at: MotionTokens.reducedFade)
        toast.minimise()
        XCTAssertTrue(toast.minimised)

        // Duplicate of generation 2 and stale older generation 1 are both rejected without adding
        // any row or delivering any notification.
        model.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "ap-1", executionGeneration: 2, command: "cmd v2", description: "", choices: ["once", "deny"], replayed: true
        ))))
        model.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "ap-1", executionGeneration: 1, command: "cmd stale", description: "", choices: ["once", "deny"], replayed: false
        ))))
        XCTAssertEqual(model.sessions[ref]?.entries.count, baselineEntryCount + 1)
        XCTAssertEqual(approvals().map(\.executionGeneration), [2])
        XCTAssertEqual(deliverer.delivered.count, 1, "replay and stale generation must not re-notify")

        let displayed = try XCTUnwrap(approvals().first)
        // Generation 3 replaces the open row in place, delivers a
        // fresh notification (not suppressed by gen 2's tracked entry), and re-expands the toast.
        model.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "ap-1", executionGeneration: 3, command: "cmd v3", description: "", choices: ["once", "deny"], replayed: false
        ))))
        XCTAssertEqual(model.sessions[ref]?.entries.count, baselineEntryCount + 1)
        let allApprovals = approvals()
        XCTAssertEqual(allApprovals.map(\.executionGeneration), [3])
        XCTAssertEqual(allApprovals[0].command, "cmd v3")
        XCTAssertNil(allApprovals[0].resolution)
        XCTAssertNotEqual(displayed.id, allApprovals[0].id)
        XCTAssertEqual(displayed.arrivalOrder, allApprovals[0].arrivalOrder)
        XCTAssertEqual(deliverer.delivered.count, 2, "newer generation must deliver a fresh notification")
        let prompts2 = ChatPendingPrompts.prompts(entries: model.sessions[ref]?.entries ?? [], secureInputs: [])
        XCTAssertEqual(prompts2.count, 1)
        XCTAssertEqual(toast.sync(prompts: prompts2, now: 1.0, reduceMotion: true), "Approval needed")
        XCTAssertFalse(toast.minimised)

        let changed = "This request changed. Review it again."
        fake.fail["respondApproval"] = .StalePrompt(message: changed)
        model.respondApproval(displayed, choice: "once")
        await eventually("stale tap explained") { model.lastError == changed }
        XCTAssertEqual(fake.displayedApprovalGeneration, 2)
        XCTAssertNil(model.approvalAnswers[displayed.id])
        XCTAssertNil(model.approvalAnswers[allApprovals[0].id])
        XCTAssertEqual(approvals(), allApprovals)
    }

    func testLateNilGenerationApprovalDoesNotWithdrawNewerNumberedNotificationOrBanner() async throws {
        let ref = try await connectAndOpen("s1")
        // Open and select a second tab so `ref` is off-screen and populates both OS notification and `promptBanner`.
        let otherRef = SessionRef(gatewayId: "g1", sessionId: "s2")
        model.openSession(gatewayId: "g1", sessionId: "s2", profile: "default", title: "Other")
        await eventually("s2 loaded") { model.sessions[otherRef]?.historyLoaded == true }
        model.setAppActive(false)

        let gate = AsyncTestGate()
        fake.respondApprovalGate = { await gate.wait() }

        // Legacy nil-generation approval arrives and is answered while its RPC stays suspended.
        model.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "ap-nil", executionGeneration: nil, command: "cmd old", description: "", choices: ["once", "deny"], replayed: false
        ))))
        let nilGen = try XCTUnwrap(model.sessions[ref]?.entries.compactMap { entry -> ApprovalRequest? in
            if case .approval(let a) = entry { return a }
            return nil
        }.first)
        XCTAssertNil(nilGen.executionGeneration)
        XCTAssertEqual(deliverer.delivered.count, 1)

        model.respondApproval(nilGen, choice: "once")
        await eventually("nil-gen rpc started") { fake.calls.contains("respondApproval") }

        // A numbered replacement (generation 2) arrives before the nil-generation RPC finishes.
        model.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "ap-nil", executionGeneration: 2, command: "cmd new", description: "", choices: ["once", "deny"], replayed: false
        ))))
        XCTAssertEqual(deliverer.delivered.count, 2)
        let notifId = AppNotificationFormatter.notificationIdentifier(ref: ref, requestId: "ap-nil")
        XCTAssertEqual(model.activePromptNotifications[notifId]?.executionGeneration, 2)
        XCTAssertEqual(model.promptBanner?.executionGeneration, 2)

        // Late nil-generation completion must NOT withdraw gen 2's notification or banner.
        gate.open()
        await eventually("nil-gen rpc completed") { model.approvalAnswers[nilGen.id] == nil }

        let gen2 = try XCTUnwrap(model.sessions[ref]?.entries.compactMap { entry -> ApprovalRequest? in
            if case .approval(let a) = entry, a.executionGeneration == 2 { return a }
            return nil
        }.first)
        XCTAssertNil(gen2.resolution)
        XCTAssertEqual(model.activePromptNotifications[notifId]?.executionGeneration, 2)
        XCTAssertEqual(model.promptBanner?.executionGeneration, 2)
        XCTAssertFalse(deliverer.allWithdrawnIds.contains(notifId))
    }

    func testLateApprovalResponseDoesNotSettleReplacementOrWithdrawItsNotification() async throws {
        let ref = try await connectAndOpen("s1")
        model.setAppActive(false)

        // Hold generation 1's RPC in flight using a continuation gate.
        let gate = AsyncTestGate()
        fake.respondApprovalGate = { await gate.wait() }

        model.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "ap-1", executionGeneration: 1, command: "cmd v1", description: "", choices: ["once", "deny"], replayed: false
        ))))
        let gen1 = try XCTUnwrap(model.sessions[ref]?.entries.compactMap { entry -> ApprovalRequest? in
            if case .approval(let a) = entry { return a }
            return nil
        }.first)
        XCTAssertEqual(deliverer.delivered.count, 1)

        // Answer generation 1; its RPC stays suspended.
        model.respondApproval(gen1, choice: "once")
        await eventually("gen1 rpc started") { fake.calls.contains("respondApproval") }

        // Generation 2 arrives while gen 1's answer is still outstanding.
        model.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "ap-1", executionGeneration: 2, command: "cmd v2", description: "", choices: ["once", "deny"], replayed: false
        ))))
        XCTAssertEqual(deliverer.delivered.count, 2)

        // Release generation 1's late RPC response.
        gate.open()
        await eventually("gen1 rpc completed") { model.approvalAnswers[gen1.id] == nil }

        // Generation 2 MUST remain unresolved AND its notification MUST remain active.
        let gen2 = try XCTUnwrap(model.sessions[ref]?.entries.compactMap { entry -> ApprovalRequest? in
            if case .approval(let a) = entry, a.executionGeneration == 2 { return a }
            return nil
        }.first)
        XCTAssertNil(gen2.resolution, "a late gen-1 response must never settle gen-2")
        let notifId = AppNotificationFormatter.notificationIdentifier(ref: ref, requestId: "ap-1")
        XCTAssertEqual(model.activePromptNotifications[notifId]?.executionGeneration, 2,
                       "a late gen-1 response must never withdraw gen-2's notification")
        XCTAssertFalse(deliverer.allWithdrawnIds.contains(notifId))
    }

    func testClarifyInFlightGuardsPreventDuplicateSubmitSkipAndLockCalls() async throws {
        let ref = try await connectAndOpen("s1")
        let q1 = ClarifyQuestion(qid: "q1", question: "Target?", choices: ["a", "b"], multiSelect: false)
        let q2 = ClarifyQuestion(qid: "q2", question: "Mode?", choices: ["fast", "safe"], multiSelect: false)
        model.apply(.session(ref, .clarifyRequested(prompt: ClarifyPrompt(
            requestId: "c1", questions: [q1, q2], batch: true, answers: [:], replayed: false
        ))))
        let req = try XCTUnwrap(model.sessions[ref]?.entries.compactMap { entry -> ClarifyRequest? in
            if case .clarify(let c) = entry { return c }
            return nil
        }.first)

        // Guard per-question lock against duplicate concurrent calls.
        let lockGate = AsyncTestGate()
        fake.lockClarifyAnswerGate = { await lockGate.wait() }
        model.lockClarifyAnswer(req, questionId: "q1", answer: "a")
        model.lockClarifyAnswer(req, questionId: "q1", answer: "b")
        await eventually("first lock started") { fake.calls.filter { $0 == "lockClarifyAnswer" }.count == 1 }
        XCTAssertEqual(fake.calls.filter { $0 == "lockClarifyAnswer" }.count, 1)
        lockGate.open()
        await eventually("lock completed") { model.clarifyLocking.isEmpty }

        // Guard Submit against duplicate Submit, Submit-then-Skip, and lock-during-Submit.
        let submitGate = AsyncTestGate()
        fake.respondClarifyGate = { await submitGate.wait() }
        model.respondClarify(req, answers: ["q1": "a", "q2": "fast"])
        model.respondClarify(req, answers: ["q1": "a", "q2": "fast"])
        model.respondClarify(req, answers: nil) // Skip while Submit in flight
        model.lockClarifyAnswer(req, questionId: "q2", answer: "safe") // Lock while Submit in flight
        await eventually("submit started") { fake.calls.filter { $0 == "respondClarify" }.count == 1 }
        XCTAssertEqual(fake.calls.filter { $0 == "respondClarify" }.count, 1, "duplicate Submit and Submit->Skip must be blocked")
        XCTAssertEqual(fake.calls.filter { $0 == "lockClarifyAnswer" }.count, 1, "lock during Submit must be blocked")

        submitGate.open()
        await eventually("clarify settled") {
            model.clarifySubmitting.isEmpty && model.sessions[ref]?.entries.contains { entry in
                if case .clarify(let c) = entry { return c.resolution != nil }
                return false
            } == true
        }
    }
}

@MainActor
private final class ToastTestNotificationDeliverer: NotificationDelivering {
    private(set) var delivered: [UserNotificationPayload] = []
    private(set) var withdrawn: [[String]] = []

    func setActivationHandler(_ handler: @escaping @MainActor (NotificationTarget) -> Void) {}
    func requestAuthorizationIfNeeded() {}
    func authorizationStatus() async -> NotificationAuthorizationStatus { .authorized }
    func deliver(_ payload: UserNotificationPayload) { delivered.append(payload) }
    func withdraw(identifiers: [String]) {
        guard !identifiers.isEmpty else { return }
        withdrawn.append(identifiers)
    }
    func updateDock(pendingCount: Int, requestAttention: Bool) {}

    var allWithdrawnIds: [String] { withdrawn.flatMap { $0 } }
}

private final class AsyncTestGate: @unchecked Sendable {
    private let lock = NSLock()
    private var isOpen = false
    private var waiters: [CheckedContinuation<Void, Never>] = []

    func wait() async {
        await withCheckedContinuation { continuation in
            let resumeNow: Bool = lock.withLock {
                if isOpen { return true }
                waiters.append(continuation)
                return false
            }
            if resumeNow {
                continuation.resume()
            }
        }
    }

    func open() {
        let toResume: [CheckedContinuation<Void, Never>] = lock.withLock {
            isOpen = true
            let pending = waiters
            waiters.removeAll()
            return pending
        }
        for waiter in toResume {
            waiter.resume()
        }
    }
}
