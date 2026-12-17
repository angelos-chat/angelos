import Foundation
import HermesCore

/// Desktop's live-sync rules (`store/live-sync.ts`): a gateway whose `gateway.ready` advertises
/// `change_events` broadcasts `cron.changed` and friends, so its polls are only slow backstops; an
/// older one keeps the legacy cadence. The rules and intervals live in the core
/// (`core/src/live_sync.rs`).
enum LiveSync {
    /// `gateway.ready`'s `change_events` (`tui_gateway/ws.py:653-659`).
    static func changeEvents(inReady payloadJson: String) -> Bool {
        liveSyncChangeEvents(payloadJson: payloadJson)
    }

    /// The Cron Jobs list: 5 min with change events, 30 s without.
    static func cronJobsInterval(changeEvents: Bool) -> Duration {
        .milliseconds(Int64(liveSyncCronJobsIntervalMs(changeEvents: changeEvents)))
    }

    /// A job's open runs list: 60 s with change events, 8 s without.
    static func cronRunsInterval(changeEvents: Bool) -> Duration {
        .milliseconds(Int64(liveSyncCronRunsIntervalMs(changeEvents: changeEvents)))
    }

    /// The pause before acting on a burst of change events (`sessions.changed`, `cron.changed`, …).
    static var changeDebounce: Duration { .milliseconds(Int64(liveSyncChangeDebounceMs())) }
    static var changeDebounceSeconds: TimeInterval { seconds(liveSyncChangeDebounceMs()) }

    /// The Bots roster poll (desktop's `useRoster`, 5 s).
    static var botRosterInterval: TimeInterval { seconds(liveSyncBotRosterIntervalMs()) }

    /// The least time between two cold roster reads on send (30 s).
    static var coldRosterRetry: TimeInterval { seconds(liveSyncColdRosterRetryMs()) }

    /// An open group room's poll: `ROOM_BACKSTOP_MS` with change events, `ROOM_POLL_MS` without.
    static func groupRoomInterval(changeEvents: Bool) -> TimeInterval {
        seconds(liveSyncGroupRoomIntervalMs(changeEvents: changeEvents))
    }

    /// How long a pin / unread write outranks sidebar reads (`UNREAD_WRITE_GUARD_MS`).
    static var flagWriteGuard: TimeInterval { seconds(liveSyncFlagWriteGuardMs()) }

    private static func seconds(_ ms: UInt64) -> TimeInterval { Double(ms) / 1000 }
}
