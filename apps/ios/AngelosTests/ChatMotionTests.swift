import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// The chat's motion decisions (spec §7.6, §7.7, §7.9), kept out of the views. Plain values: no
/// main actor, so these also run in the Linux harness.
final class ChatMotionTests: XCTestCase {
    // MARK: Streamed text (§7.7)

    func testTextOnScreenBeforeTheViewCameIsShownInFull() {
        let reveal = StreamReveal(shown: "Two things")
        XCTAssertTrue(reveal.isSettled)
        XCTAssertEqual(reveal.segments(of: "Two things"), [.init(start: 0, end: 10, arrivedAt: nil)])
    }

    func testEachChunkFadesFromWhenItArrived() {
        var reveal = StreamReveal(shown: "Two")
        reveal.register("Two things", at: 100)
        reveal.register("Two things line up", at: 100.1)
        XCTAssertEqual(reveal.segments(of: "Two things line up"), [
            .init(start: 0, end: 3, arrivedAt: nil),
            .init(start: 3, end: 10, arrivedAt: 100),
            .init(start: 10, end: 18, arrivedAt: 100.1),
        ])
        XCTAssertEqual(reveal.lastArrival, 100.1)
        XCTAssertFalse(reveal.isSettled)
    }

    /// Text drawn before `register` (the frame `onChange` follows) starts invisible, not in full,
    /// so a chunk never flashes before it fades in.
    func testTextNotRegisteredYetStartsInvisible() {
        var reveal = StreamReveal(shown: "Two")
        reveal.register("Two things", at: 100)
        XCTAssertEqual(reveal.segments(of: "Two things line"), [
            .init(start: 0, end: 3, arrivedAt: nil),
            .init(start: 3, end: 10, arrivedAt: 100),
            .init(start: 10, end: 15, arrivedAt: .infinity),
        ])
        XCTAssertEqual(StreamReveal.opacity(age: 100 - .infinity), 0)
    }

    /// Already shown text never animates again: done chunks join the settled start.
    func testFinishedChunksAreShownInFullAndNeverAgainAnimated() {
        var reveal = StreamReveal(shown: "")
        reveal.register("Pin", at: 10)
        reveal.register("Pin wlan1", at: 10.2)
        reveal.prune(at: 10 + MotionTokens.word + 0.01)
        XCTAssertEqual(reveal.segments(of: "Pin wlan1"), [
            .init(start: 0, end: 3, arrivedAt: nil),
            .init(start: 3, end: 9, arrivedAt: 10.2),
        ])
        reveal.prune(at: 10.2 + MotionTokens.word + 0.01)
        XCTAssertTrue(reveal.isSettled)
        XCTAssertEqual(reveal.segments(of: "Pin wlan1"), [.init(start: 0, end: 9, arrivedAt: nil)])
        // A later chunk prunes on its own registration too.
        reveal.register("Pin wlan1 to", at: 20)
        XCTAssertEqual(reveal.segments(of: "Pin wlan1 to"), [
            .init(start: 0, end: 9, arrivedAt: nil),
            .init(start: 9, end: 12, arrivedAt: 20),
        ])
    }

    /// A tail that does not continue what was shown is a new paragraph: it fades in whole.
    func testANewParagraphFadesInWhole() {
        var reveal = StreamReveal(shown: "Two things line up with the drops.")
        XCTAssertEqual(reveal.segments(of: "Pin"), [.init(start: 0, end: 3, arrivedAt: .infinity)])
        reveal.register("Pin", at: 5)
        XCTAssertEqual(reveal.segments(of: "Pin"), [.init(start: 0, end: 3, arrivedAt: 5)])
        reveal.register("", at: 6)
        XCTAssertTrue(reveal.isSettled)
        XCTAssertEqual(reveal.segments(of: ""), [])
    }

    func testOffsetsCountUTF8() {
        var reveal = StreamReveal(shown: "café")
        reveal.register("café 🐴", at: 1)
        XCTAssertEqual(reveal.segments(of: "café 🐴"), [
            .init(start: 0, end: 5, arrivedAt: nil),
            .init(start: 5, end: 10, arrivedAt: 1),
        ])
    }

    /// A paragraph view that comes while the chat is live (a new paragraph, a new segment after a
    /// tool) fades its first chunk; one that comes as the chat opens mid-reply shows it in full.
    func testANewParagraphViewFadesItsFirstChunk() {
        let live = StreamReveal(opening: "Pin", fades: true, at: 5)
        XCTAssertEqual(live.segments(of: "Pin"), [.init(start: 0, end: 3, arrivedAt: 5)])
        XCTAssertEqual(live.lastArrival, 5)
        let opened = StreamReveal(opening: "Pin wlan1", fades: false, at: 5)
        XCTAssertTrue(opened.isSettled)
        XCTAssertEqual(opened.segments(of: "Pin wlan1"), [.init(start: 0, end: 9, arrivedAt: nil)])
        XCTAssertEqual(StreamReveal(opening: "", fades: true, at: 5).segments(of: ""), [])
    }

    func testAChunkFadesAndSharpensOverAWord() {
        XCTAssertEqual(StreamReveal.opacity(age: 0), 0)
        XCTAssertEqual(StreamReveal.opacity(age: -1), 0)
        XCTAssertEqual(StreamReveal.opacity(age: MotionTokens.word), 1, accuracy: 1e-9)
        XCTAssertEqual(StreamReveal.opacity(age: 10), 1, accuracy: 1e-9)
        XCTAssertEqual(StreamReveal.opacity(age: MotionTokens.word / 2), 0.9375, accuracy: 1e-9)
        XCTAssertEqual(StreamReveal.blur(age: 0), 6, accuracy: 1e-9)
        XCTAssertEqual(StreamReveal.blur(age: MotionTokens.word), 0, accuracy: 1e-9)
        var last = -1.0
        for step in 0...28 {
            let value = StreamReveal.opacity(age: Double(step) / 100)
            XCTAssertGreaterThanOrEqual(value, last)
            last = value
        }
    }

    // MARK: Arrivals (§7.9)

    func testOnlyTheMessageJustSentSpringsUp() {
        let now = Date(timeIntervalSinceReferenceDate: 0)
        let fresh = now.addingTimeInterval(-0.2)
        XCTAssertTrue(ArrivalPolicy.userBubbleSprings(sentHere: true, chatSettled: true, sentAt: fresh, now: now))
        XCTAssertFalse(ArrivalPolicy.userBubbleSprings(sentHere: true, chatSettled: true, sentAt: now.addingTimeInterval(-5), now: now), "scrolled back to")
        XCTAssertFalse(ArrivalPolicy.userBubbleSprings(sentHere: false, chatSettled: true, sentAt: fresh, now: now), "history or another app")
        XCTAssertFalse(ArrivalPolicy.userBubbleSprings(sentHere: true, chatSettled: false, sentAt: fresh, now: now), "the chat is still opening")
    }

    /// Only `appendUserMessage` (this device, this session) marks a message as sent here: not
    /// history (whose missing timestamps become "now"), not another app's prompt.
    func testOnlyAMessageSentFromThisDeviceIsMarkedSentHere() {
        var state = SessionState(ref: SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default")
        state.appendUserMessage("from this phone", operatorName: nil, attachments: [])
        state.apply(.otherClientPrompt(admissionId: "a1", text: "from the desktop"))
        let history = SessionState.entries(from: [
            TranscriptMessage(role: "user", text: "old", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: nil, rowId: nil, displayKind: nil),
        ], ref: state.ref)
        func sentHere(_ entries: [TimelineEntry]) -> [String: Bool] {
            var out: [String: Bool] = [:]
            for case .message(let message) in entries { out[message.text] = message.sentHere }
            return out
        }
        XCTAssertEqual(sentHere(state.entries), ["from this phone": true, "from the desktop": false])
        XCTAssertEqual(sentHere(history), ["old": false])
        // History's made-up date is fresh, yet it never springs.
        for case .message(let message) in history {
            XCTAssertFalse(ArrivalPolicy.userBubbleSprings(sentHere: message.sentHere, chatSettled: true, sentAt: message.date, now: Date()))
        }
        XCTAssertEqual(state.lastLocalPromptId, state.entries.first?.id)
        XCTAssertFalse(history.contains { $0.id == state.lastLocalPromptId })
    }

    func testLocalIdentityClearsOnRemovalOrFullSnapshot() {
        var state = SessionState(ref: SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default")
        let first = state.appendUserMessage("one", operatorName: nil, attachments: [])
        let last = state.appendUserMessage("two", operatorName: nil, attachments: [])
        state.removeEntry(id: first)
        XCTAssertEqual(state.lastLocalPromptId, last)
        state.removeEntry(id: last)
        XCTAssertNil(state.lastLocalPromptId)
        let next = state.appendUserMessage("three", operatorName: nil, attachments: [])
        state.load(FakeGatewayClient.snapshot("s1"), includesMessages: false)
        XCTAssertEqual(state.lastLocalPromptId, next)
        state.load(FakeGatewayClient.snapshot("s1"), includesMessages: true)
        XCTAssertNil(state.lastLocalPromptId)
    }

    func testOnlyAToolThatJustStartedRisesIn() {
        let now = Date(timeIntervalSinceReferenceDate: 0)
        let fresh = now.addingTimeInterval(-0.1)
        XCTAssertTrue(ArrivalPolicy.toolRises(startedAt: fresh, running: true, chatSettled: true, now: now))
        XCTAssertFalse(ArrivalPolicy.toolRises(startedAt: fresh, running: false, chatSettled: true, now: now), "a finished call (history)")
        XCTAssertFalse(ArrivalPolicy.toolRises(startedAt: fresh, running: true, chatSettled: false, now: now), "the chat is still opening")
        XCTAssertFalse(ArrivalPolicy.toolRises(startedAt: now.addingTimeInterval(-3), running: true, chatSettled: true, now: now))
    }

    // MARK: Thinking (§7.6)

    /// Without a `begin`, a segment thinks from its first streamed reasoning to its first reply
    /// text; the time a tool runs between segments never counts.
    func testThinkingClockCountsOnlyItsOwnSegment() {
        // At the reference date: near 1970 a Date's Double keeps only ~1e-7 s, too coarse here.
        let t0 = Date(timeIntervalSinceReferenceDate: 0)
        var clock = ThinkingClock()
        clock.streamed(isText: false, at: t0)
        clock.streamed(isText: false, at: t0.addingTimeInterval(1))
        clock.streamed(isText: true, at: t0.addingTimeInterval(4.2))
        clock.streamed(isText: true, at: t0.addingTimeInterval(5))
        XCTAssertEqual(clock.commit(hasReasoning: true, at: t0.addingTimeInterval(9)) ?? -1, 4.2, accuracy: 1e-6)
        XCTAssertEqual(clock, ThinkingClock(), "starts over after a commit")
        // Reasoning only, committed by a tool starting at +3 s.
        clock.streamed(isText: false, at: t0)
        XCTAssertEqual(clock.commit(hasReasoning: true, at: t0.addingTimeInterval(3)) ?? -1, 3, accuracy: 1e-6)
        // After a 30 s tool, the next segment counts from its own first chunk.
        clock.streamed(isText: false, at: t0.addingTimeInterval(33))
        clock.streamed(isText: true, at: t0.addingTimeInterval(34))
        XCTAssertEqual(clock.commit(hasReasoning: true, at: t0.addingTimeInterval(40)) ?? -1, 1, accuracy: 1e-6)
        // No reasoning, or reasoning that did not stream (only text did): nothing to say.
        clock.streamed(isText: true, at: t0)
        XCTAssertNil(clock.commit(hasReasoning: false, at: t0.addingTimeInterval(2)))
        clock.streamed(isText: true, at: t0)
        XCTAssertNil(clock.commit(hasReasoning: true, at: t0.addingTimeInterval(2)))
    }

    /// The committed message keeps how long its segment thought (in memory), so its row reads
    /// "Thought for …" instead of falling back to "Thought"; history and unstreamed reasoning have none.
    func testACommittedSegmentKeepsHowLongItThought() {
        var state = SessionState(ref: SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default")
        state.apply(.messageStart(turnId: "t1"))
        state.apply(.reasoning(channel: "thinking", text: "Look at the log"))
        state.apply(.messageDelta(text: "Checking"))
        state.apply(.toolStart(toolId: "c1", name: "shell", context: "ls", arguments: "{}", preview: nil))
        state.apply(.messageDelta(text: "Done"))
        state.apply(.messageComplete(text: "Done", status: "complete", reasoning: "given only at the end", error: nil))
        let replies = state.entries.compactMap { entry -> ChatMessage? in
            if case .message(let message) = entry, message.role == .assistant { return message }
            return nil
        }
        XCTAssertEqual(replies.map(\.text), ["Checking", "Done"])
        let first = replies.first?.thoughtFor
        XCTAssertNotNil(first, "the streamed reasoning was timed")
        XCTAssertGreaterThanOrEqual(first ?? -1, 0)
        XCTAssertLessThan(first ?? 99, 5)
        // The tool never completed, so no second segment began: its reasoning, which only came
        // with message.complete, has no start to be timed from.
        XCTAssertNil(replies.last?.thoughtFor)
        let history = SessionState.entries(from: [
            TranscriptMessage(role: "assistant", text: "", reasoning: "thinking", toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: nil, rowId: 2, displayKind: nil),
        ], ref: state.ref)
        for case .message(let message) in history { XCTAssertNil(message.thoughtFor) }
    }

    /// The model owns the segment start: the turn's start, kept when reasoning arrives (the
    /// live counter never jumps back to 0.0s), and begun again when the last tool completes.
    func testTheThinkingStartDoesNotResetWhenReasoningArrives() {
        let t0 = Date(timeIntervalSinceReferenceDate: 0)
        var clock = ThinkingClock()
        clock.begin(at: t0)
        clock.streamed(isText: false, at: t0.addingTimeInterval(2.3))
        XCTAssertEqual(clock.startedAt, t0)
        XCTAssertNil(clock.thought)
        clock.streamed(isText: true, at: t0.addingTimeInterval(4))
        XCTAssertEqual(clock.thought ?? -1, 4, accuracy: 1e-6)

        var state = SessionState(ref: SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default")
        state.apply(.messageStart(turnId: "t1"))
        let start = state.thinkingClock.startedAt
        XCTAssertNotNil(start, "the turn's start begins the first segment")
        state.apply(.reasoning(channel: "thinking", text: "Look"))
        XCTAssertEqual(state.thinkingClock.startedAt, start)
        state.apply(.toolStart(toolId: "c1", name: "shell", context: "ls", arguments: "{}", preview: nil))
        XCTAssertNil(state.thinkingClock.startedAt, "committed with the segment")
        state.apply(.toolComplete(toolId: "c1", name: "shell", output: "ok", summary: nil, inlineDiff: nil, durationS: 0.1, todos: nil))
        XCTAssertNotNil(state.thinkingClock.startedAt, "the last tool done begins the next segment")
    }

    /// A provider that sends its reasoning whole (`available`) is measured from the message start
    /// to the reply text, not 0.0s; the committed reply keeps exactly what the live row showed.
    func testAWholeReasoningIsMeasuredFromTheMessageStart() {
        let t0 = Date(timeIntervalSinceReferenceDate: 0)
        var clock = ThinkingClock()
        clock.begin(at: t0)
        clock.streamed(isText: false, at: t0.addingTimeInterval(3))
        clock.streamed(isText: true, at: t0.addingTimeInterval(3.5))
        XCTAssertEqual(clock.commit(hasReasoning: true, at: t0.addingTimeInterval(9)) ?? -1, 3.5, accuracy: 1e-6)

        var state = SessionState(ref: SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default")
        state.apply(.messageStart(turnId: "t1"))
        let start = state.thinkingClock.startedAt
        state.apply(.reasoning(channel: "available", text: "The whole reasoning at once"))
        state.apply(.messageDelta(text: "Hi"))
        XCTAssertEqual(state.thinkingClock.startedAt, start)
        let live = state.thinkingClock.thought
        XCTAssertNotNil(live)
        if let start, let textAt = state.thinkingClock.textAt {
            XCTAssertEqual(live ?? -1, textAt.timeIntervalSince(start), accuracy: 1e-6)
        } else {
            XCTFail("the clock has a start and a reply-text time")
        }
        state.apply(.toolStart(toolId: "c1", name: "shell", context: "ls", arguments: "{}", preview: nil))
        let committed = state.entries.compactMap { entry -> ChatMessage? in
            if case .message(let message) = entry, message.role == .assistant { return message }
            return nil
        }
        XCTAssertEqual(committed.count, 1)
        XCTAssertEqual(committed.first?.thoughtFor ?? -1, live ?? -2, accuracy: 1e-6)
    }

    /// A resync (`load` with messages) drops the streamed segment, and its clock with it.
    func testAResyncClearsTheThinkingClock() {
        var state = SessionState(ref: SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default")
        state.apply(.messageStart(turnId: "t1"))
        state.apply(.reasoning(channel: "thinking", text: "Look"))
        state.apply(.messageDelta(text: "Hi"))
        XCTAssertNotEqual(state.thinkingClock, ThinkingClock())
        let snapshot = SessionSnapshot(
            sessionId: "s1", storedSessionId: "s1", profile: "default", running: true, revision: 1, executionGeneration: 1,
            messageCount: 0, messages: [], pending: [], info: .empty
        )
        state.load(snapshot, includesMessages: true)
        XCTAssertEqual(state.thinkingClock, ThinkingClock())
    }

    /// README R1: past a minute the count reads "1m 15s", not "75.3s"; a
    /// finished thought never reads "0.0s".
    func testThinkingLabels() {
        XCTAssertEqual(ThinkingLabel.seconds(0), "0.0s")
        XCTAssertEqual(ThinkingLabel.seconds(4.25), "4.2s")
        XCTAssertEqual(ThinkingLabel.seconds(2.1), "2.1s")
        XCTAssertEqual(ThinkingLabel.seconds(75.31), "1m 15s")
        XCTAssertEqual(ThinkingLabel.seconds(-3), "0.0s")
        XCTAssertEqual(ThinkingLabel.thought(for: 4.2), "Thought for 4.2s")
        XCTAssertEqual(ThinkingLabel.thought(for: 0.04), "Thought for <0.1s")
        XCTAssertEqual(ThinkingLabel.thought(for: nil), "Thought")
        XCTAssertEqual(ThinkingLabel.thinking, "Thinking")
    }

    /// The Thinking row's count is the core's one duration format (R1), rounding down as the
    /// header's `formatElapsed` does under a minute.
    func testThinkingSecondsAgreeWithTheCore() {
        for seconds in [0, 0.05, 0.1, 2.1, 4.04, 4.25, 4.29, 6.1, 6.15, 59.94, 59.96, 59.99, -3] {
            let parts = formatElapsed(seconds: seconds)
            XCTAssertEqual(ThinkingLabel.seconds(seconds), "\(parts.wholeSeconds).\(parts.tenths)s", "\(seconds)")
        }
        XCTAssertEqual(ThinkingLabel.seconds(61), "1m 01s")
        XCTAssertEqual(ThinkingLabel.seconds(125.7), "2m 05s")
        XCTAssertEqual(ThinkingLabel.seconds(3_661.25), "1h 01m")
    }

    func testTheRunningDotPulsesOncePerLoop() {
        XCTAssertEqual(PulseMotion.swell(at: 0), 0, accuracy: 1e-9)
        XCTAssertEqual(PulseMotion.swell(at: 0.4), 0.5, accuracy: 1e-9)
        XCTAssertEqual(PulseMotion.swell(at: 0.8), 1, accuracy: 1e-9)
        XCTAssertEqual(PulseMotion.swell(at: 1.6), 0, accuracy: 1e-9)
        XCTAssertEqual(PulseMotion.swell(at: 1.6 + 0.8), 1, accuracy: 1e-9)
        XCTAssertEqual(PulseMotion.swell(at: -0.8), 1, accuracy: 1e-9)
        XCTAssertEqual(PulseMotion.spread, 5)
        XCTAssertEqual(PulseMotion.startOpacity, 0.55)
        XCTAssertEqual(MotionTokens.pulse, 1.6)
    }

    func testShimmerSweepsLeftToRightOncePerLoop() {
        XCTAssertEqual(ShimmerMotion.gradientStart(phase: 0), -1.6, accuracy: 1e-9)
        XCTAssertEqual(ShimmerMotion.gradientStart(phase: 0.5), -0.32, accuracy: 1e-9)
        XCTAssertEqual(ShimmerMotion.gradientStart(phase: 1), -1.6, accuracy: 1e-9, "wraps")
        XCTAssertEqual(ShimmerMotion.gradientStart(phase: 0.999_999), 0.96, accuracy: 1e-4)
        // The bright band's centre starts left of the text and ends right of it.
        let centre = { (phase: Double) in ShimmerMotion.gradientStart(phase: phase) + 0.5 * ShimmerMotion.widthFactor }
        XCTAssertLessThan(centre(0), 0)
        XCTAssertGreaterThan(centre(0.999), 1)
        XCTAssertEqual(ShimmerMotion.phase(at: 0), 0)
        XCTAssertEqual(ShimmerMotion.phase(at: 0.85), 0.5, accuracy: 1e-9)
        XCTAssertEqual(ShimmerMotion.phase(at: 1.7 + 0.85), 0.5, accuracy: 1e-9)
        XCTAssertEqual(ShimmerMotion.phase(at: -0.85), 0.5, accuracy: 1e-9)
        XCTAssertEqual(ShimmerMotion.stops, [0, 0.38, 0.5, 0.62, 1])
    }
}
