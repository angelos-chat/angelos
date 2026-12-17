import Foundation
import HermesCore

/// The line under a chat's title (job spec §8): what a running turn is doing, or, idle on a
/// phone, the gateway connection as the app's connection indicator already words it. Pure, with
/// the same vectors in every app; nothing new comes from the gateway. Which parts show is the
/// core's (`chatHeaderStatus`, `formatElapsed`); the words are these.
enum ChatHeaderStatus {
    enum Platform: Sendable {
        case desktop
        case phone
    }

    /// - Parameters:
    ///   - busy: a turn is running.
    ///   - model: the name the composer's model pill shows for this chat.
    ///   - effort: the effort pill's label.
    ///   - runningTools: tools running in this turn (desktop).
    ///   - elapsed: seconds since the turn started (desktop).
    ///   - includeEffort: a phone with room for the effort (Android); iOS passes false.
    ///   - idleConnection: the connection as the app already words it (`casa · P2P`); nil when it
    ///     has no such short wording, and then an idle phone shows nothing.
    static func line(
        busy: Bool,
        model: String?,
        effort: String?,
        runningTools: Int,
        elapsed: TimeInterval,
        platform: Platform,
        includeEffort: Bool = true,
        idleConnection: String? = nil
    ) -> String? {
        let status = chatHeaderStatus(input: HeaderStatusInput(
            busy: busy,
            platform: platform == .desktop ? .desktop : .phone,
            model: model,
            effort: effort,
            includeEffort: includeEffort,
            runningTools: UInt32(clamping: runningTools),
            elapsedSeconds: elapsed,
            idleConnection: idleConnection
        ))
        switch status.state {
        case .hidden:
            return nil
        case .idle:
            return status.connection
        case .running:
            var parts = ["Running"]
            if let model = status.model { parts.append(model) }
            if let effort = status.effort { parts.append(effort) }
            if status.toolCount >= 1 { parts.append("\(status.toolCount) \(status.toolCount == 1 ? "tool" : "tools")") }
            if let elapsed = status.elapsed { parts.append(elapsedText(elapsed)) }
            return parts.joined(separator: " · ")
        }
    }

    /// A turn's time, rounded down to the tenth: `6.1s` under a minute, `1m 05s` from a minute.
    static func elapsedText(_ seconds: TimeInterval) -> String {
        elapsedText(formatElapsed(seconds: seconds))
    }

    private static func elapsedText(_ parts: ElapsedParts) -> String {
        if parts.minutes == 0 { return "\(parts.wholeSeconds).\(parts.tenths)s" }
        let rest = parts.secondsOfMinute
        return "\(parts.minutes)m \(rest < 10 ? "0" : "")\(rest)s"
    }
}
