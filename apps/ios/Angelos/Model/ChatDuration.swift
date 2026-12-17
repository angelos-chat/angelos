import Foundation
import HermesCore

/// Every time a chat shows, in one format (rule R1, the core's `format_duration`): Thinking, a
/// tool's running and finished time, a run's total, the processes row. The core splits the
/// duration into parts (rounded down); the words around them are the app's.
enum ChatDuration {
    /// `seconds` in `style`: "4.2s", "1m 05s", "1h 02m"; "12s" (`whole`); "<0.1s" for a finished
    /// time under a tenth.
    static func text(_ seconds: TimeInterval, style: DurationStyle) -> String {
        words(formatDuration(seconds: seconds.isFinite ? seconds : 0, style: style))
    }

    static func words(_ parts: DurationParts) -> String {
        switch parts.form {
        case .seconds:
            if let tenths = parts.tenths { return "\(parts.seconds).\(tenths)s" }
            return "\(parts.seconds)s"
        case .minutes:
            return "\(parts.minutes)m \(twoDigits(parts.seconds))s"
        case .hours:
            return "\(parts.hours)h \(twoDigits(parts.minutes))m"
        case .underTenth:
            return "<0.1s"
        }
    }

    private static func twoDigits(_ value: UInt32) -> String {
        value < 10 ? "0\(value)" : "\(value)"
    }
}
