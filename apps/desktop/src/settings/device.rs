//! Settings' pages kept on this Mac that MR 4 left out: Notifications, Storage, Bot relay and
//! About, as the Swift app's pages have them (`SettingsView.swift`, `GroupRelaySettings.swift`) and,
//! for Storage, as Android's (`ChatCacheSettings.kt`). What they decide is in
//! `crate::settings_device`, tested on Linux.

use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};

use super::{
    Event, Settings,
    mono::{card, group, note, page, pill, row, switch_row, value},
};
use crate::{
    gateway::Request,
    notifications,
    settings_device::{
        self, PermissionAction, RELAY_STATUS_EVERY, RelayDetail, StoragePart, format_bytes,
        permission_row, relay_detail,
    },
    settings_nav::Page,
    theme,
};

/// Which of Storage's parts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StorageKind {
    CachedChats,
    DownloadedFiles,
}

impl Settings {
    /// A page kept on this Mac came to the front (selected, or Settings opened on it): read what
    /// it shows now.
    pub(super) fn device_page_opened(&mut self, cx: &mut Context<Self>) {
        self.relay_poll = None;
        match self.page {
            Page::Notifications => self.read_permission(cx),
            Page::Storage => {
                self.measure(StorageKind::CachedChats, cx);
                self.measure(StorageKind::DownloadedFiles, cx);
            }
            Page::BotRelay => self.poll_relay(cx),
            _ => {}
        }
    }

    // MARK: Notifications

    fn read_permission(&mut self, cx: &mut Context<Self>) {
        let reading = notifications::permission();
        cx.spawn(async move |this, cx| {
            let permission = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.permission = Some(permission);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn set_notification_prefs(
        &mut self,
        change: impl FnOnce(&mut settings_device::NotificationPrefs),
        cx: &mut Context<Self>,
    ) {
        let before = self.notification_prefs;
        change(&mut self.notification_prefs);
        if self.notification_prefs == before {
            return;
        }
        // Turned on: macOS asks once, as iOS does (`requestAuthorizationIfNeeded`).
        if self.notification_prefs.enabled && !before.enabled {
            self.ask_permission(cx);
        }
        cx.emit(Event::Notifications(self.notification_prefs));
        cx.notify();
    }

    fn ask_permission(&mut self, cx: &mut Context<Self>) {
        let asking = notifications::request_permission();
        cx.spawn(async move |this, cx| {
            asking.await;
            let _ = this.update(cx, |this, cx| this.read_permission(cx));
        })
        .detach();
    }

    pub(super) fn notifications_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let prefs = self.notification_prefs;
        let enabled = self.interactive();
        let mut rows = vec![
            switch_row(
                "notify-enabled",
                "Notifications",
                None,
                prefs.enabled,
                enabled,
            )
            .when(enabled, |row| {
                row.on_click(cx.listener(|this, _, _, cx| {
                    this.set_notification_prefs(|prefs| prefs.enabled = !prefs.enabled, cx)
                }))
            })
            .into_any_element(),
            switch_row(
                "notify-sound",
                "Sound",
                None,
                prefs.sound,
                enabled && prefs.sound_switch_enabled(),
            )
            .when(enabled && prefs.sound_switch_enabled(), |row| {
                row.on_click(cx.listener(|this, _, _, cx| {
                    this.set_notification_prefs(|prefs| prefs.sound = !prefs.sound, cx)
                }))
            })
            .into_any_element(),
            switch_row(
                "notify-badge",
                "Badge",
                Some("On the Dock icon"),
                prefs.badge,
                enabled,
            )
            .when(enabled, |row| {
                row.on_click(cx.listener(|this, _, _, cx| {
                    this.set_notification_prefs(|prefs| prefs.badge = !prefs.badge, cx)
                }))
            })
            .into_any_element(),
        ];
        if let Some((shown, action)) = self.permission.and_then(permission_row) {
            let mut permission = row("macOS permission", None);
            if let Some(shown) = shown {
                permission = permission.child(value(shown));
            }
            if let Some(action) = action {
                let label = match action {
                    PermissionAction::Allow => "Allow notifications",
                    PermissionAction::OpenSystemSettings => "Open System Settings",
                };
                permission = permission.child(
                    pill("notify-permission", label, false, enabled).when(enabled, |pill| {
                        pill.on_click(cx.listener(move |this, _, _, cx| match action {
                            PermissionAction::Allow => this.ask_permission(cx),
                            PermissionAction::OpenSystemSettings => {
                                cx.open_url(&notifications::settings_url())
                            }
                        }))
                    }),
                );
            }
            rows.push(permission.into_any_element());
        }
        page([group(
            None,
            card(rows),
            Some(
                "A notice when a chat waits on you (an approval, a question, a password or a \
                 secret); the badge counts them. Notices come while Angelos runs."
                    .into(),
            ),
        )])
    }

    // MARK: Bot relay

    /// Turns the relay on or off, remembers it, and starts asking how it runs.
    pub(super) fn set_bot_relay(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.bot_relay == enabled {
            return;
        }
        self.bot_relay = enabled;
        self.relay_status = None;
        let _ = self.requests.send(Request::SetBotRelay(enabled));
        cx.emit(Event::BotRelay(enabled));
        self.poll_relay(cx);
        cx.notify();
    }

    /// While the Bot relay page shows a relay that is on, its status is read every 3 s (iOS).
    fn poll_relay(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::BotRelay || !self.bot_relay {
            self.relay_poll = None;
            return;
        }
        let _ = self.requests.send(Request::BotRelayStatus);
        self.relay_poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(RELAY_STATUS_EVERY).await;
                let asked = this.update(cx, |this, _| {
                    this.page == Page::BotRelay
                        && this.bot_relay
                        && this.requests.send(Request::BotRelayStatus).is_ok()
                });
                if !matches!(asked, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// The core's answer: what the relay is doing.
    pub fn relay_received(&mut self, status: hermes_core::BotRelayStatus, cx: &mut Context<Self>) {
        self.relay_status = Some(status);
        if self.page == Page::BotRelay {
            cx.notify();
        }
    }

    pub(super) fn bot_relay_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let enabled = self.interactive();
        let on = self.bot_relay;
        let mut rows = vec![
            switch_row(
                "bot-relay",
                "Relay messages between gateways",
                None,
                on,
                enabled,
            )
            .when(enabled, |row| {
                row.on_click(cx.listener(move |this, _, _, cx| this.set_bot_relay(!on, cx)))
            })
            .into_any_element(),
        ];
        match relay_detail(on, self.relay_status.as_ref()) {
            RelayDetail::Off => {}
            RelayDetail::Starting => rows.push(
                row("Starting relay…", None)
                    .text_color(theme::muted())
                    .child(theme::busy_ring(14.))
                    .into_any_element(),
            ),
            RelayDetail::Running { line, error } => {
                rows.push(
                    div()
                        .px(px(14.))
                        .py(px(11.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_size(px(12.5))
                        .text_color(theme::muted())
                        .child(line)
                        .when_some(error, |detail, error| {
                            detail.child(div().text_color(theme::warning()).child(error))
                        })
                        .into_any_element(),
                );
            }
        }
        page([group(
            None,
            card(rows),
            Some(
                "Lets bots on different gateways message each other while Angelos runs. Leave it \
                 off when Hermes Desktop is relaying the same gateways. A gateway without SSH \
                 tickets can relay only for its default bot."
                    .into(),
            ),
        )])
    }

    // MARK: Storage

    fn storage_part(&mut self, kind: StorageKind) -> &mut StoragePart {
        match kind {
            StorageKind::CachedChats => &mut self.storage_cache,
            StorageKind::DownloadedFiles => &mut self.storage_media,
        }
    }

    fn storage_dir(&self, kind: StorageKind) -> std::path::PathBuf {
        match kind {
            StorageKind::CachedChats => self.cache_dir.clone(),
            StorageKind::DownloadedFiles => crate::media_store::media_dir(),
        }
    }

    fn measure(&mut self, kind: StorageKind, cx: &mut Context<Self>) {
        let directory = self.storage_dir(kind);
        let size = cx
            .background_executor()
            .spawn(async move { settings_device::directory_size(&directory) });
        cx.spawn(async move |this, cx| {
            let size = size.await;
            let _ = this.update(cx, |this, cx| {
                let part = this.storage_part(kind);
                if !part.clearing {
                    part.size = Some(size);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Deletes what the part keeps and says how much it freed. What is on screen stays; chats are
    /// kept again as they are opened, and pictures fetched again as they are drawn.
    fn clear(&mut self, kind: StorageKind, cx: &mut Context<Self>) {
        if !self.storage_part(kind).begin_clear() {
            return;
        }
        let directory = self.storage_dir(kind);
        let work = cx.background_executor().spawn(async move {
            let result =
                settings_device::clear_directory(&directory).map_err(|error| error.to_string());
            (result, settings_device::directory_size(&directory))
        });
        cx.spawn(async move |this, cx| {
            let (result, size) = work.await;
            let _ = this.update(cx, |this, cx| {
                if kind == StorageKind::DownloadedFiles {
                    crate::media::forget_all(cx);
                }
                this.storage_part(kind).cleared(result, size);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn storage_group(
        &self,
        kind: StorageKind,
        title: &'static str,
        description: &'static str,
        clear: &'static str,
        cleared: impl Fn(&str) -> String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let part = match kind {
            StorageKind::CachedChats => &self.storage_cache,
            StorageKind::DownloadedFiles => &self.storage_media,
        };
        let id = match kind {
            StorageKind::CachedChats => "clear-cached-chats",
            StorageKind::DownloadedFiles => "clear-downloaded-files",
        };
        let enabled = self.interactive() && !part.clearing;
        // Android's order: the part and its size, the button, what it keeps, what a clear freed.
        let size = part
            .size
            .map(|size| SharedString::from(format!("Using {} on this Mac", format_bytes(size))));
        let action = row(title, size)
            .child(if part.clearing {
                theme::busy_ring(14.)
            } else {
                pill(id, clear, false, enabled)
                    .when(enabled, |pill| {
                        pill.on_click(cx.listener(move |this, _, _, cx| this.clear(kind, cx)))
                    })
                    .into_any_element()
            })
            .into_any_element();
        let outcome = match (&part.error, part.freed) {
            (Some(error), _) => Some(note(error.clone()).text_color(theme::danger())),
            (None, Some(freed)) => Some(note(cleared(&format_bytes(freed)))),
            (None, None) => None,
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(card([action]))
            .child(note(description))
            .children(outcome)
            .into_any_element()
    }

    pub(super) fn storage_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let chats = self.storage_group(
            StorageKind::CachedChats,
            "Cached chats",
            "Your chat list and the chats you opened most recently are kept on this Mac, so \
             they show as soon as the app opens. The gateway’s copy replaces them each time it \
             answers.",
            "Clear cached chats",
            |freed| format!("Cleared {freed}. Chats you open are kept again as you use the app."),
            cx,
        );
        let files = self.storage_group(
            StorageKind::DownloadedFiles,
            "Downloaded files",
            "Pictures and videos from chats are kept on this Mac, so they show again at once. \
             Copies you saved elsewhere stay.",
            "Clear downloaded files",
            |freed| format!("Cleared {freed}."),
            cx,
        );
        page([chats, files])
    }

    // MARK: About

    pub(super) fn about_panel(&self) -> AnyElement {
        page([group(
            None,
            card([row("Version", None)
                .child(value(app_version()))
                .into_any_element()]),
            None,
        )])
    }
}

/// The bundle's version and build (`Support/Info.plist`), as iOS's `AppVersion.text` says them.
fn app_version() -> String {
    let bundle = objc2_foundation::NSBundle::mainBundle();
    let read = |key: &str| {
        bundle
            .objectForInfoDictionaryKey(&objc2_foundation::NSString::from_str(key))
            .and_then(|value| value.downcast::<objc2_foundation::NSString>().ok())
            .map(|value| value.to_string())
    };
    settings_device::version_text(
        read("CFBundleShortVersionString").as_deref(),
        read("CFBundleVersion").as_deref(),
    )
}
