import Foundation
import HermesCore

// Cron runs in the sidebar. The rules live in the core (`core/src/cron_jobs.rs`): which sessions
// are cron runs, their order, and grouping runs by job from the scheduler's
// "<job name> · <Mon DD HH:MM>" titles.

extension ProfileSessions {
    /// Scheduled runs stay out of both the recent and project conversation lists.
    var conversationSessions: [SessionSummary] { HermesCore.conversationSessions(group: self) }
    /// The profile's own sessions as listed under it: cron runs go under Cron Jobs and pinned rows
    /// to the Pinned block (desktop `sidebar/index.tsx:729-756`).
    var listedSessions: [SessionSummary] { HermesCore.listedSessions(group: self) }
}

extension SessionSummary {
    var isCronSession: Bool { HermesCore.isCronSession(session: self) }
}

extension CronSessionRow {
    /// Every cron run across `groups`, newest first.
    static func rows(_ groups: [ProfileSessions]) -> [Self] { cronSessionRows(groups: groups) }
}

extension CronJobGroup {
    /// `"Price watch · Nov 11 20:05"` → `("Price watch", "Nov 11 20:05")`; anything else → (title, nil).
    static func split(_ title: String) -> CronJobSplit { splitCronJobTitle(title: title) }

    /// `rows` (newest first) grouped by profile and job, the job with the newest run first.
    static func groups(_ rows: [CronSessionRow]) -> [Self] { cronJobGroups(rows: rows) }
}
