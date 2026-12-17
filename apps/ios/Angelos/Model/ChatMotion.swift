import Foundation
import HermesCore

/// Which part of the paragraph being streamed is new (spec §7.7): each chunk fades in (and
/// sharpens from a blur) over `MotionTokens.word` from when it arrived; text already shown is
/// never animated again. Offsets count UTF-8 bytes of the tail, which only ever grows at its end
/// while one paragraph streams; a tail that no longer starts with what was shown is a new
/// paragraph and fades in whole.
struct StreamReveal: Equatable, Sendable {
    struct Chunk: Equatable, Sendable {
        /// UTF-8 offsets in the tail.
        let start: Int
        let end: Int
        /// Seconds since the reference date.
        let arrivedAt: Double
    }

    /// A run of the tail and how it draws: `arrivedAt == nil` is shown in full; `.infinity` is
    /// not shown yet (it arrived after the last `register`, so it starts at zero).
    struct Segment: Equatable, Sendable {
        let start: Int
        let end: Int
        let arrivedAt: Double?
    }

    /// The tail as last registered.
    private(set) var shown: String
    /// The chunks still fading, oldest first.
    private(set) var chunks: [Chunk] = []

    /// What was on screen before this view came: shown in full.
    init(shown: String = "") {
        self.shown = shown
    }

    /// A paragraph view coming on screen. While the chat is live (`fades`: a new paragraph, or a
    /// new segment after a tool) its first chunk fades in from `now`; when the chat has just
    /// opened in the middle of a reply, what is there is shown in full.
    init(opening tail: String, fades: Bool, at now: Double) {
        self.init(shown: fades ? "" : tail)
        if fades { register(tail, at: now) }
    }

    /// Nothing is fading.
    var isSettled: Bool { chunks.isEmpty }

    /// The latest arrival, to schedule the `prune` after it.
    var lastArrival: Double? { chunks.last?.arrivedAt }

    /// The tail is now `tail`: what it adds to what was shown is a chunk arriving `now`; a tail
    /// that does not continue what was shown starts over, whole.
    mutating func register(_ tail: String, at now: Double) {
        prune(at: now)
        if tail.hasPrefix(shown) {
            let start = shown.utf8.count
            let end = tail.utf8.count
            if end > start { chunks.append(Chunk(start: start, end: end, arrivedAt: now)) }
        } else {
            chunks = tail.isEmpty ? [] : [Chunk(start: 0, end: tail.utf8.count, arrivedAt: now)]
        }
        shown = tail
    }

    /// Chunks done fading are shown in full.
    mutating func prune(at now: Double) {
        chunks.removeAll { now - $0.arrivedAt >= MotionTokens.word }
    }

    /// How to draw `tail` at `now`: the settled start, each fading chunk, and what came after
    /// the last `register` (not shown yet). Empty runs are left out.
    func segments(of tail: String) -> [Segment] {
        let length = tail.utf8.count
        guard tail.hasPrefix(shown) else {
            return length > 0 ? [Segment(start: 0, end: length, arrivedAt: .infinity)] : []
        }
        var out: [Segment] = []
        var cursor = 0
        for chunk in chunks where chunk.end <= length {
            if chunk.start > cursor { out.append(Segment(start: cursor, end: chunk.start, arrivedAt: nil)) }
            out.append(Segment(start: chunk.start, end: chunk.end, arrivedAt: chunk.arrivedAt))
            cursor = chunk.end
        }
        let registered = shown.utf8.count
        if registered > cursor { out.append(Segment(start: cursor, end: registered, arrivedAt: nil)) }
        if length > max(registered, cursor) {
            out.append(Segment(start: max(registered, cursor), end: length, arrivedAt: .infinity))
        }
        return out
    }

    /// A chunk's opacity `age` seconds after it arrived (quartic ease-out over `word`).
    static func opacity(age: Double) -> Double {
        guard age.isFinite, age > 0 else { return 0 }
        return MotionTokens.smooth(age / MotionTokens.word)
    }

    /// A chunk's blur radius `age` seconds after it arrived: 6 → 0 with the fade.
    static func blur(age: Double) -> Double {
        MotionTokens.wordBlur * (1 - opacity(age: age))
    }
}

/// Which rows arrive with motion (§7.9). Only something that just happened animates; a row a
/// history load or a scroll brings back shows at once.
enum ArrivalPolicy {
    /// How recent "just now" is.
    static let freshWindow: TimeInterval = 1.0

    /// The owner's message springs up from the composer as it is sent: sent from this device in
    /// this session (not history, whose dates may be made up, nor another app's prompt), after the
    /// chat settled, a moment ago (not brought back by a scroll).
    static func userBubbleSprings(sentHere: Bool, chatSettled: Bool, sentAt: Date, now: Date) -> Bool {
        sentHere && chatSettled && isFresh(sentAt, now: now)
    }

    /// A tool card rises in as its call starts, once the chat has settled.
    static func toolRises(startedAt: Date, running: Bool, chatSettled: Bool, now: Date) -> Bool {
        chatSettled && running && isFresh(startedAt, now: now)
    }

    /// A self-improvement review line fades in (<= 150 ms opacity, none with Reduce Motion) when it arrives live.
    static func reviewFades(arrivedAt: Date?, chatSettled: Bool, now: Date) -> Bool {
        guard chatSettled, let arrivedAt else { return false }
        return isFresh(arrivedAt, now: now)
    }

    static func isFresh(_ date: Date, now: Date) -> Bool {
        let age = now.timeIntervalSince(date)
        return age >= -freshWindow && age < freshWindow
    }
}

/// The thinking row's words (§7.6): "Thinking" with the seconds so far, then "Thought for 4.2s".
/// Never the gateway's spinner text (the core drops `thinking.delta`).
enum ThinkingLabel {
    static let thinking = "Thinking"
    /// A reply's reasoning whose length nobody measured (from history).
    static let thought = "Thought"

    /// The live count (R1 `tenths`): "0.0s", "4.2s", then "1m 15s".
    static func seconds(_ elapsed: TimeInterval) -> String {
        ChatDuration.text(elapsed, style: .tenths)
    }

    /// "Thought for 4.2s" (R1 `finished`: never "0.0s"), or "Thought" when nobody measured it.
    static func thought(for elapsed: TimeInterval?) -> String {
        guard let elapsed else { return thought }
        return "Thought for \(ChatDuration.text(elapsed, style: .finished))"
    }
}

/// Times a segment's thinking (§7.6), in memory only, and owns its start so the live Thinking row
/// and the committed "Thought for 4.2s" agree: a segment begins when the turn starts and again
/// when its last running tool completes (`begin`); without one (after an interim commit), its
/// first streamed reasoning starts it. It thinks until its first reply text (or, with no text,
/// its commit). A segment ends when it is committed (`SessionState.flushStreaming`), so the time a
/// tool runs between segments never counts.
struct ThinkingClock: Equatable, Sendable {
    private(set) var startedAt: Date?
    private(set) var textAt: Date?

    /// A segment begins at `now`: the turn started, or its last running tool completed.
    mutating func begin(at now: Date) {
        startedAt = now
        textAt = nil
    }

    /// Reasoning (`isText` false) or reply text streamed for the segment at `now`. Reasoning
    /// never moves a start already set, so the live counter does not jump when it arrives.
    mutating func streamed(isText: Bool, at now: Date) {
        if isText {
            if startedAt != nil, textAt == nil { textAt = now }
        } else if startedAt == nil {
            startedAt = now
        }
    }

    /// How long the segment thought, once its reply text began: what `commit` will report.
    var thought: TimeInterval? {
        guard let startedAt, let textAt else { return nil }
        return max(0, textAt.timeIntervalSince(startedAt))
    }

    /// The segment is committed at `now`: how long it thought (nil when it had no reasoning, or
    /// its reasoning did not stream), and the clock starts over for the next segment.
    mutating func commit(hasReasoning: Bool, at now: Date) -> TimeInterval? {
        defer { self = ThinkingClock() }
        guard hasReasoning, let startedAt else { return nil }
        return max(0, (textAt ?? now).timeIntervalSince(startedAt))
    }
}

/// The Thinking shimmer (§7.6): a light band MUTED → TEXT → MUTED sweeping left to right once per
/// `MotionTokens.shimmerLoop`. As the mockup's CSS: a gradient 2.6 × the text's width, its
/// position moving from 100 % to −60 %; the band is the middle 24 % of it.
enum ShimmerMotion {
    static let widthFactor = 2.6
    /// The gradient's stops: MUTED to 38 %, TEXT at 50 %, MUTED from 62 %.
    static let stops: [Double] = [0, 0.38, 0.5, 0.62, 1]

    /// Where the gradient starts, in text widths from the text's leading edge, at `phase` (0…1).
    static func gradientStart(phase: Double) -> Double {
        let p = phase - phase.rounded(.down)
        // CSS background-position x%: offset = (box − image) · x, image = 2.6 · box.
        let from = (1 - widthFactor) * 1.0
        let to = (1 - widthFactor) * -0.6
        return from + (to - from) * p
    }

    /// The loop's phase at a time (seconds).
    static func phase(at time: Double) -> Double {
        let loop = MotionTokens.shimmerLoop
        let t = time.truncatingRemainder(dividingBy: loop)
        return (t < 0 ? t + loop : t) / loop
    }
}

/// A running tool's live dot (§7.4): a ring around it swells to 5 pt while it fades out, then
/// comes back, once per `MotionTokens.pulse`, eased in and out (the mockup's `pulse` keyframes).
enum PulseMotion {
    static let spread = 5.0
    static let startOpacity = 0.55

    /// 0 → 1 → 0 over one loop.
    static func swell(at time: Double) -> Double {
        let loop = MotionTokens.pulse
        var t = time.truncatingRemainder(dividingBy: loop) / loop
        if t < 0 { t += 1 }
        let p = t < 0.5 ? t * 2 : (1 - t) * 2
        return p * p * (3 - 2 * p)
    }
}
