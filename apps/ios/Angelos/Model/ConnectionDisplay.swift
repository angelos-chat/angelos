import Foundation

/// Pure connection chrome debouncing and copy helper shared by iOS chat view and chat list.
enum ConnectionDisplay {
    static let quietDelay: TimeInterval = 1.5
    static let escalationDelay: TimeInterval = 5.0

    enum InputStatus: Equatable, Sendable {
        case disconnected
        case connecting
        case connected
        case reconnecting(attempt: Int, message: String)
        case failed(message: String)
    }

    enum TransportHint: Equatable, Sendable {
        case none
        case ssh
        case p2p
    }

    enum Level: Equatable, Sendable {
        case hidden
        case paused
        case offline
        case quiet
        case escalated
        case disconnected
        case failed
    }

    struct Presentation: Equatable, Sendable {
        let level: Level
        let title: String
        let detail: String?
        let actionTitle: String?
        let systemImage: String?
        let showsSpinner: Bool
        let isError: Bool
        var requiresSignIn: Bool = false
    }

    static func resolve(
        status: InputStatus,
        isOnline: Bool,
        elapsed: TimeInterval,
        delayMs: UInt64? = nil,
        isRunning: Bool = false,
        transport: TransportHint = .none,
        paused: Bool = false,
        needsSignIn: Bool = false
    ) -> Presentation {
        // D4: paused takes display precedence over offline, error, and disconnected states.
        if paused {
            return Presentation(
                level: .paused,
                title: "Paused",
                detail: nil,
                actionTitle: "Resume",
                systemImage: "pause.circle",
                showsSpinner: false,
                isError: false
            )
        }
        if case .connected = status {
            return Presentation(
                level: .hidden,
                title: "",
                detail: nil,
                actionTitle: nil,
                systemImage: nil,
                showsSpinner: false,
                isError: false
            )
        }
        if !isOnline {
            return Presentation(
                level: .offline,
                title: "No internet connection",
                detail: nil,
                actionTitle: nil,
                systemImage: "wifi.slash",
                showsSpinner: false,
                isError: false
            )
        }
        switch status {
        case .connected:
            return Presentation(
                level: .hidden,
                title: "",
                detail: nil,
                actionTitle: nil,
                systemImage: nil,
                showsSpinner: false,
                isError: false
            )
        case .disconnected:
            return Presentation(
                level: .disconnected,
                title: needsSignIn ? "Signed out" : "Disconnected",
                detail: nil,
                actionTitle: needsSignIn ? "Sign in" : "Connect",
                systemImage: "bolt.horizontal.circle",
                showsSpinner: false,
                isError: false,
                requiresSignIn: needsSignIn
            )
        case .failed(let message):
            return Presentation(
                level: .failed,
                title: message,
                detail: nil,
                actionTitle: needsSignIn ? "Sign in" : "Reconnect",
                systemImage: "bolt.horizontal.circle.fill",
                showsSpinner: false,
                isError: true,
                requiresSignIn: needsSignIn
            )
        case .connecting:
            if elapsed >= escalationDelay {
                return Presentation(
                    level: .escalated,
                    title: "Connecting…",
                    detail: transportDetail(transport),
                    actionTitle: nil,
                    systemImage: nil,
                    showsSpinner: true,
                    isError: false
                )
            }
            if elapsed >= quietDelay {
                return Presentation(
                    level: .quiet,
                    title: quietConnectingTitle(transport),
                    detail: nil,
                    actionTitle: nil,
                    systemImage: nil,
                    showsSpinner: true,
                    isError: false
                )
            }
            return Presentation(
                level: .hidden,
                title: "",
                detail: nil,
                actionTitle: nil,
                systemImage: nil,
                showsSpinner: false,
                isError: false
            )
        case let .reconnecting(attempt, message):
            let trimmedReason = message.trimmingCharacters(in: .whitespacesAndNewlines)
            let reason = trimmedReason.isEmpty ? nil : trimmedReason
            let delaySeconds = delayMs.flatMap { $0 > 0 ? Int(($0 + 999) / 1000) : nil }
            if elapsed >= escalationDelay || attempt >= 2 {
                let title = attempt > 0 ? "Reconnecting (attempt \(attempt + 1))" : "Reconnecting…"
                let detail = escalatedDetail(
                    isRunning: isRunning,
                    reason: reason,
                    delaySeconds: delaySeconds
                )
                return Presentation(
                    level: .escalated,
                    title: title,
                    detail: detail,
                    actionTitle: nil,
                    systemImage: nil,
                    showsSpinner: true,
                    isError: false
                )
            }
            if elapsed >= quietDelay {
                let title = isRunning ? "Reconnecting… Turn continues on gateway." : "Reconnecting…"
                return Presentation(
                    level: .quiet,
                    title: title,
                    detail: nil,
                    actionTitle: nil,
                    systemImage: nil,
                    showsSpinner: true,
                    isError: false
                )
            }
            return Presentation(
                level: .hidden,
                title: "",
                detail: nil,
                actionTitle: nil,
                systemImage: nil,
                showsSpinner: false,
                isError: false
            )
        }
    }

    /// Elapsed seconds since `start` at `instant` (`0` when `start` is `nil`).
    static func elapsed(
        since start: ContinuousClock.Instant?,
        at instant: ContinuousClock.Instant
    ) -> TimeInterval {
        guard let start else { return 0 }
        let d = start.duration(to: instant)
        return max(0, Double(d.components.seconds) + Double(d.components.attoseconds) / 1_000_000_000_000_000_000.0)
    }

    /// Time remaining until the next debounce threshold (`1.5s` or `5.0s`), or `nil` when settled.
    static func nextThresholdDelay(
        status: InputStatus,
        isOnline: Bool,
        elapsed: TimeInterval,
        paused: Bool = false
    ) -> TimeInterval? {
        guard !paused, isOnline else { return nil }
        switch status {
        case .connecting:
            if elapsed < quietDelay { return quietDelay - elapsed }
            if elapsed < escalationDelay { return escalationDelay - elapsed }
            return nil
        case let .reconnecting(attempt, _):
            if attempt >= 2 { return nil }
            if elapsed < quietDelay { return quietDelay - elapsed }
            if elapsed < escalationDelay { return escalationDelay - elapsed }
            return nil
        case .connected, .disconnected, .failed:
            return nil
        }
    }

    private static func quietConnectingTitle(_ transport: TransportHint) -> String {
        switch transport {
        case .ssh: "Opening the SSH tunnel…"
        case .p2p: "Finding the server over P2P…"
        case .none: "Connecting…"
        }
    }

    private static func transportDetail(_ transport: TransportHint) -> String? {
        switch transport {
        case .ssh: "Opening the SSH tunnel…"
        case .p2p: "Finding the server over P2P…"
        case .none: nil
        }
    }

    private static func escalatedDetail(
        isRunning: Bool,
        reason: String?,
        delaySeconds: Int?
    ) -> String? {
        var parts: [String] = []
        if isRunning { parts.append("Turn continues on gateway.") }
        if let reason { parts.append(reason) }
        if let delaySeconds { parts.append("Retrying in \(delaySeconds)s") }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}
