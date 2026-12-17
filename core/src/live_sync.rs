//! Desktop's live-sync rules (`store/live-sync.ts`, `apps/ios/Angelos/Model/LiveSync.swift`):
//! a gateway whose `gateway.ready` advertises `change_events` broadcasts `cron.changed` and
//! friends, so its polls are only slow backstops; an older one keeps the legacy cadence.

use serde_json::Value;

/// `use-background-sync.ts:713-714` `CRON_BACKSTOP_INTERVAL_MS` (5 min).
pub const CRON_JOBS_BACKSTOP_INTERVAL_SECS: u64 = 5 * 60;
/// `use-background-sync.ts:713-714` `CRON_POLL_INTERVAL_MS` (30 s).
pub const CRON_JOBS_POLL_INTERVAL_SECS: u64 = 30;
/// `cron-jobs-section.tsx:39-40` `PEEK_BACKSTOP_INTERVAL_MS` (60 s).
pub const CRON_RUNS_BACKSTOP_INTERVAL_SECS: u64 = 60;
/// `cron-jobs-section.tsx:39-40` `PEEK_POLL_INTERVAL_MS` (8 s).
pub const CRON_RUNS_POLL_INTERVAL_SECS: u64 = 8;
/// Coalescing delay for bursty gateway change events (`sessions.changed`, `cron.changed`,
/// `projects.changed`, `groups.changed`; `HermesAppModel.swift:733,1693,1704`).
pub const CHANGE_EVENT_DEBOUNCE_MS: u64 = 400;
/// `useRoster` (`data.ts:955-966`) poll interval (5 s; `HermesAppModel+Bots.swift:53,223`).
pub const BOT_ROSTER_POLL_INTERVAL_SECS: u64 = 5;
/// Minimum interval between cold roster reads on send (30 s; `HermesAppModel+Bots.swift:461`).
pub const BOT_ROSTER_COLD_RETRY_SECS: u64 = 30;
/// `ROOM_POLL_MS` (2 s; `HermesAppModel+Groups.swift:98`).
pub const GROUP_ROOM_POLL_INTERVAL_SECS: u64 = 2;
/// `ROOM_BACKSTOP_MS` (15 s; `HermesAppModel+Groups.swift:99`).
pub const GROUP_ROOM_BACKSTOP_INTERVAL_SECS: u64 = 15;
/// `UNREAD_WRITE_GUARD_MS` (10 s; `HermesAppModel+SessionExtras.swift:51`).
pub const FLAG_WRITE_GUARD_SECS: u64 = 10;

/// `gateway.ready`'s `change_events` (`tui_gateway/ws.py:653-659`, `LiveSync.swift:8-11`).
#[uniffi::export]
pub fn live_sync_change_events(payload_json: String) -> bool {
    serde_json::from_str::<Value>(&payload_json)
        .ok()
        .and_then(|v| v.as_object()?.get("change_events")?.as_bool())
        .unwrap_or(false)
}

/// The Cron Jobs list interval in seconds (`LiveSync.swift:15-17`: 5 min with `change_events`, 30 s without).
#[uniffi::export]
pub fn live_sync_cron_jobs_interval_secs(change_events: bool) -> u64 {
    if change_events {
        CRON_JOBS_BACKSTOP_INTERVAL_SECS
    } else {
        CRON_JOBS_POLL_INTERVAL_SECS
    }
}

/// The Cron Jobs list interval in milliseconds (`LiveSync.swift:15-17`).
#[uniffi::export]
pub fn live_sync_cron_jobs_interval_ms(change_events: bool) -> u64 {
    live_sync_cron_jobs_interval_secs(change_events) * 1_000
}

/// A job's open runs list interval in seconds (`LiveSync.swift:21-23`: 60 s with `change_events`, 8 s without).
#[uniffi::export]
pub fn live_sync_cron_runs_interval_secs(change_events: bool) -> u64 {
    if change_events {
        CRON_RUNS_BACKSTOP_INTERVAL_SECS
    } else {
        CRON_RUNS_POLL_INTERVAL_SECS
    }
}

/// A job's open runs list interval in milliseconds (`LiveSync.swift:21-23`).
#[uniffi::export]
pub fn live_sync_cron_runs_interval_ms(change_events: bool) -> u64 {
    live_sync_cron_runs_interval_secs(change_events) * 1_000
}

/// Coalescing delay in milliseconds for gateway change events (`sessions.changed`, `cron.changed`, `projects.changed`).
#[uniffi::export]
pub fn live_sync_change_debounce_ms() -> u64 {
    CHANGE_EVENT_DEBOUNCE_MS
}

/// Hermes Bots roster poll interval in milliseconds (5 s).
#[uniffi::export]
pub fn live_sync_bot_roster_interval_ms() -> u64 {
    BOT_ROSTER_POLL_INTERVAL_SECS * 1_000
}

/// Minimum interval in milliseconds before retrying a cold roster read (30 s).
#[uniffi::export]
pub fn live_sync_cold_roster_retry_ms() -> u64 {
    BOT_ROSTER_COLD_RETRY_SECS * 1_000
}

/// Open group-chat room poll interval in milliseconds (15 s with push/change events, 2 s without).
#[uniffi::export]
pub fn live_sync_group_room_interval_ms(change_events: bool) -> u64 {
    if change_events {
        GROUP_ROOM_BACKSTOP_INTERVAL_SECS * 1_000
    } else {
        GROUP_ROOM_POLL_INTERVAL_SECS * 1_000
    }
}

/// Pin / unread write guard window in milliseconds (10 s).
#[uniffi::export]
pub fn live_sync_flag_write_guard_ms() -> u64 {
    FLAG_WRITE_GUARD_SECS * 1_000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_events_and_backstop_intervals_follow_desktop() {
        assert!(live_sync_change_events(r#"{"change_events": true, "heartbeat": true}"#.into()));
        assert!(!live_sync_change_events(r#"{"change_events": false}"#.into()));
        assert!(!live_sync_change_events("{}".into()));
        assert!(!live_sync_change_events(r#"{"change_events": "true"}"#.into()));
        assert!(!live_sync_change_events("not json".into()));

        assert_eq!(live_sync_cron_jobs_interval_secs(true), 300);
        assert_eq!(live_sync_cron_runs_interval_secs(true), 60);
        assert_eq!(live_sync_cron_jobs_interval_secs(false), 30);
        assert_eq!(live_sync_cron_runs_interval_secs(false), 8);
        assert_eq!(live_sync_cron_jobs_interval_ms(true), 300_000);
        assert_eq!(live_sync_cron_jobs_interval_ms(false), 30_000);
        assert_eq!(live_sync_cron_runs_interval_ms(true), 60_000);
        assert_eq!(live_sync_cron_runs_interval_ms(false), 8_000);
        assert_eq!(live_sync_change_debounce_ms(), 400);
        assert_eq!(live_sync_bot_roster_interval_ms(), 5_000);
        assert_eq!(live_sync_cold_roster_retry_ms(), 30_000);
        assert_eq!(live_sync_group_room_interval_ms(true), 15_000);
        assert_eq!(live_sync_group_room_interval_ms(false), 2_000);
        assert_eq!(live_sync_flag_write_guard_ms(), 10_000);
    }
}
