//! What Settings' pages kept on this Mac decide, without GPUI (so `portable/` tests it on Linux):
//! About's version line, the Notifications switches and what each one gates, the Bot relay's
//! status line, and Storage's sizes. The Swift app's pages are the reference
//! (`SettingsView.swift`, `GroupRelaySettings.swift`); Storage follows Android's
//! (`ChatCacheSettings.kt`), as iOS has none.

use std::{fs, io, path::Path, sync::Arc};

use hermes_core::{BotRelayStatus, HermesClient};
use serde::{Deserialize, Serialize};

// MARK: - About

/// The app's version and build, as iOS's `AppVersion.text` says them: `0.1.0 (171)`. A build run
/// with `cargo run` has no bundle, so no build number: its crate version alone.
pub fn version_text(short: Option<&str>, build: Option<&str>) -> String {
    let short = short
        .map(str::trim)
        .filter(|short| !short.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    match build.map(str::trim).filter(|build| !build.is_empty()) {
        Some(build) => format!("{short} ({build})"),
        None => short.to_owned(),
    }
}

// MARK: - Notifications

/// The Notifications page's switches (iOS `NotificationPreferences`), kept in
/// `desktop-state.json`. Each is on until turned off, also for a state saved before they existed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationPrefs {
    /// A notice in Notification Center when a chat waits on the owner.
    pub enabled: bool,
    /// The notice plays the default sound.
    pub sound: bool,
    /// The Dock icon counts the requests waiting.
    pub badge: bool,
}

impl Default for NotificationPrefs {
    fn default() -> Self {
        Self {
            enabled: true,
            sound: true,
            badge: true,
        }
    }
}

impl NotificationPrefs {
    /// The number on the Dock icon for `waiting` requests: none while the badge is off.
    pub fn badge_count(self, waiting: usize) -> usize {
        if self.badge { waiting } else { 0 }
    }

    /// Whether the Dock icon bounces for a request that gets no notice (notifications off) while
    /// the app is behind another: only while the badge, which then changes, is on (iOS
    /// `handleSessionNotification`). With notices on, the notice itself bounces it.
    pub fn bounces_without_notice(self, app_active: bool) -> bool {
        !self.enabled && !app_active && self.badge
    }

    /// Sound only means something while notices are on (iOS disables its switch).
    pub fn sound_switch_enabled(self) -> bool {
        self.enabled
    }
}

/// What macOS lets the app do (iOS `NotificationAuthorizationStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationPermission {
    NotDetermined,
    Denied,
    Allowed,
    /// `cargo run`: no bundle, so no Notification Center.
    Unbundled,
}

/// What the permission row offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionAction {
    /// Ask macOS (its prompt shows once).
    Allow,
    /// macOS said no: only System Settings can change that.
    OpenSystemSettings,
}

/// The permission row: its value, if any, and its button, if any. None for an unbundled build,
/// which cannot notify at all.
pub fn permission_row(
    permission: NotificationPermission,
) -> Option<(Option<&'static str>, Option<PermissionAction>)> {
    match permission {
        NotificationPermission::Allowed => Some((Some("Allowed"), None)),
        NotificationPermission::Denied => Some((
            Some("Not allowed"),
            Some(PermissionAction::OpenSystemSettings),
        )),
        NotificationPermission::NotDetermined => Some((None, Some(PermissionAction::Allow))),
        NotificationPermission::Unbundled => None,
    }
}

// MARK: - Bot relay

/// The relay's line under its switch while it runs (iOS `GroupPhoneRules.relayStatusLine`).
pub fn relay_status_line(status: &BotRelayStatus) -> String {
    let outboxes = if status.routes == 1 {
        "outbox"
    } else {
        "outboxes"
    };
    let gateways = if status.gateways == 1 {
        "gateway"
    } else {
        "gateways"
    };
    format!(
        "Watching {} {outboxes} on {} {gateways} · {} delivered · {} waiting",
        status.routes, status.gateways, status.delivered, status.waiting
    )
}

/// What the Bot relay page shows under its switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayDetail {
    /// Off: nothing.
    Off,
    /// Turned on, and the core has not said it runs yet.
    Starting,
    /// Running: its status line, and its last error if it had one.
    Running { line: String, error: Option<String> },
}

pub fn relay_detail(enabled: bool, status: Option<&BotRelayStatus>) -> RelayDetail {
    match status {
        _ if !enabled => RelayDetail::Off,
        Some(status) if status.enabled => RelayDetail::Running {
            line: relay_status_line(status),
            error: status.last_error.clone(),
        },
        _ => RelayDetail::Starting,
    }
}

/// The gateway worker's half of the switch: turns the core's relay on or off (iOS
/// `setBotRelay(enabled:)`) and says how it is now.
pub async fn set_relay(client: Arc<HermesClient>, enabled: bool) -> BotRelayStatus {
    client.clone().set_bot_relay(enabled).await;
    client.bot_relay_status()
}

/// How often the page asks the core for the relay's status while it shows a running relay (iOS
/// polls every 3 s).
pub const RELAY_STATUS_EVERY: std::time::Duration = std::time::Duration::from_secs(3);

// MARK: - Storage

/// The bytes the files under `directory` take (links are not followed); 0 when it is missing.
pub fn directory_size(directory: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(directory) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => directory_size(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |meta| meta.len()),
            _ => 0,
        })
        .sum()
}

/// Deletes everything under `directory` (keeping the directory itself) and returns the bytes it
/// freed. A missing directory frees nothing. Stops at the first entry it cannot delete.
pub fn clear_directory(directory: &Path) -> io::Result<u64> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let mut freed = 0;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            let size = directory_size(&path);
            fs::remove_dir_all(&path)?;
            freed += size;
        } else {
            let size = entry.metadata().map_or(0, |meta| meta.len());
            fs::remove_file(&path)?;
            freed += size;
        }
    }
    Ok(freed)
}

/// A size as Finder says it (decimal units, as `ByteCountFormatter`'s file style and Android's
/// `formatShortFileSize`): `512 bytes`, `1.5 KB`, `12 MB`, `1.2 GB`.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return if bytes == 1 {
            "1 byte".into()
        } else {
            format!("{bytes} bytes")
        };
    }
    let mut value = bytes as f64 / 1000.;
    let mut unit = 0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.;
        unit += 1;
    }
    let text = if value < 10. {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    format!("{} {}", text.trim_end_matches(".0"), UNITS[unit])
}

/// One of Storage's two parts: its size, once read, and what its last clear freed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoragePart {
    pub size: Option<u64>,
    pub freed: Option<u64>,
    pub clearing: bool,
    pub error: Option<String>,
}

impl StoragePart {
    /// A clear started: the button waits until it is done.
    pub fn begin_clear(&mut self) -> bool {
        if self.clearing {
            return false;
        }
        self.clearing = true;
        self.error = None;
        true
    }

    /// A clear finished: what it freed, and the size read after it.
    pub fn cleared(&mut self, result: Result<u64, String>, size: u64) {
        self.clearing = false;
        self.size = Some(size);
        match result {
            Ok(freed) => self.freed = Some(freed),
            Err(error) => self.error = Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_is_the_bundles_short_version_and_build() {
        assert_eq!(version_text(Some("0.1.0"), Some("171")), "0.1.0 (171)");
        assert_eq!(version_text(Some(" 0.2.0 "), Some("")), "0.2.0");
        // `cargo run`: no bundle.
        assert_eq!(version_text(None, None), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn notification_switches_start_on_and_a_state_saved_before_them_keeps_them_on() {
        assert_eq!(
            NotificationPrefs::default(),
            NotificationPrefs {
                enabled: true,
                sound: true,
                badge: true
            }
        );
        let old: NotificationPrefs = serde_json::from_str("{}").unwrap();
        assert_eq!(old, NotificationPrefs::default());
        let some: NotificationPrefs = serde_json::from_str(r#"{"sound":false}"#).unwrap();
        assert!(some.enabled && !some.sound && some.badge);
        let off = NotificationPrefs {
            enabled: false,
            sound: true,
            badge: false,
        };
        let text = serde_json::to_string(&off).unwrap();
        assert_eq!(
            serde_json::from_str::<NotificationPrefs>(&text).unwrap(),
            off
        );
    }

    #[test]
    fn each_notification_switch_gates_its_own_part() {
        let on = NotificationPrefs::default();
        assert_eq!(on.badge_count(3), 3);
        assert!(on.sound_switch_enabled());
        // A notice bounces the Dock itself.
        assert!(!on.bounces_without_notice(false));

        let no_badge = NotificationPrefs { badge: false, ..on };
        assert_eq!(no_badge.badge_count(3), 0);

        let no_notices = NotificationPrefs {
            enabled: false,
            ..on
        };
        assert!(!no_notices.sound_switch_enabled());
        assert!(no_notices.bounces_without_notice(false));
        assert!(!no_notices.bounces_without_notice(true));
        assert!(
            !NotificationPrefs {
                badge: false,
                ..no_notices
            }
            .bounces_without_notice(false)
        );
        assert_eq!(no_notices.badge_count(2), 2);
    }

    #[test]
    fn the_permission_row_offers_what_macos_allows() {
        assert_eq!(
            permission_row(NotificationPermission::Allowed),
            Some((Some("Allowed"), None))
        );
        assert_eq!(
            permission_row(NotificationPermission::Denied),
            Some((
                Some("Not allowed"),
                Some(PermissionAction::OpenSystemSettings)
            ))
        );
        assert_eq!(
            permission_row(NotificationPermission::NotDetermined),
            Some((None, Some(PermissionAction::Allow)))
        );
        assert_eq!(permission_row(NotificationPermission::Unbundled), None);
    }

    fn status(enabled: bool, routes: u32, gateways: u32) -> BotRelayStatus {
        BotRelayStatus {
            enabled,
            routes,
            gateways,
            delivered: 4,
            waiting: 1,
            last_error: None,
        }
    }

    #[test]
    fn the_relay_line_counts_outboxes_gateways_and_messages() {
        assert_eq!(
            relay_status_line(&status(true, 3, 2)),
            "Watching 3 outboxes on 2 gateways · 4 delivered · 1 waiting"
        );
        assert_eq!(
            relay_status_line(&status(true, 1, 1)),
            "Watching 1 outbox on 1 gateway · 4 delivered · 1 waiting"
        );
    }

    #[test]
    fn the_relay_says_it_is_starting_until_the_core_runs_it() {
        assert_eq!(
            relay_detail(false, Some(&status(true, 1, 1))),
            RelayDetail::Off
        );
        assert_eq!(relay_detail(true, None), RelayDetail::Starting);
        assert_eq!(
            relay_detail(true, Some(&status(false, 0, 0))),
            RelayDetail::Starting
        );
        let mut failing = status(true, 2, 1);
        failing.last_error = Some("casa: socket closed".into());
        assert_eq!(
            relay_detail(true, Some(&failing)),
            RelayDetail::Running {
                line: "Watching 2 outboxes on 1 gateway · 4 delivered · 1 waiting".into(),
                error: Some("casa: socket closed".into()),
            }
        );
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "hermes-settings-device-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn storage_counts_every_file_and_clearing_frees_them_but_keeps_the_folder() {
        let directory = scratch("clear");
        fs::write(directory.join("lists.json"), vec![0; 300]).unwrap();
        fs::create_dir_all(directory.join("casa/chats")).unwrap();
        fs::write(directory.join("casa/chats/a.json"), vec![0; 1200]).unwrap();
        fs::write(directory.join("casa/chats/b.json"), vec![0; 500]).unwrap();
        assert_eq!(directory_size(&directory), 2000);

        assert_eq!(clear_directory(&directory).unwrap(), 2000);
        assert!(directory.is_dir());
        assert_eq!(directory_size(&directory), 0);
        assert_eq!(clear_directory(&directory).unwrap(), 0);

        // Nothing kept yet: nothing to count or free.
        let missing = directory.join("never-made");
        assert_eq!(directory_size(&missing), 0);
        assert_eq!(clear_directory(&missing).unwrap(), 0);
        let _ = fs::remove_dir_all(directory);
    }

    #[cfg(unix)]
    #[test]
    fn storage_does_not_follow_a_link_out_of_its_folder() {
        let directory = scratch("link");
        let outside = scratch("link-outside");
        fs::write(outside.join("keep.bin"), vec![0; 4000]).unwrap();
        std::os::unix::fs::symlink(&outside, directory.join("elsewhere")).unwrap();
        assert_eq!(directory_size(&directory), 0);
        clear_directory(&directory).unwrap();
        assert!(outside.join("keep.bin").is_file());
        let _ = fs::remove_dir_all(directory);
        let _ = fs::remove_dir_all(outside);
    }

    #[test]
    fn sizes_read_as_finder_says_them() {
        assert_eq!(format_bytes(0), "0 bytes");
        assert_eq!(format_bytes(1), "1 byte");
        assert_eq!(format_bytes(999), "999 bytes");
        assert_eq!(format_bytes(1000), "1 KB");
        assert_eq!(format_bytes(1500), "1.5 KB");
        assert_eq!(format_bytes(12_400_000), "12 MB");
        assert_eq!(format_bytes(128_000_000), "128 MB");
        assert_eq!(format_bytes(999_999), "1 MB");
        assert_eq!(format_bytes(1_234_000_000), "1.2 GB");
    }

    #[test]
    fn a_clear_runs_once_at_a_time_and_says_what_it_freed() {
        let mut part = StoragePart {
            size: Some(5000),
            ..Default::default()
        };
        assert!(part.begin_clear());
        assert!(!part.begin_clear());
        part.cleared(Ok(5000), 0);
        assert_eq!(
            part,
            StoragePart {
                size: Some(0),
                freed: Some(5000),
                clearing: false,
                error: None
            }
        );
        assert!(part.begin_clear());
        part.cleared(Err("Permission denied".into()), 120);
        assert_eq!(part.error.as_deref(), Some("Permission denied"));
        assert_eq!(part.size, Some(120));
        assert!(!part.clearing);
    }
}
