//! macOS notifications for a chat that waits on the owner, the Dock badge, and the way back: a
//! press on a notification opens its chat. The words come from the core, as the Swift app's do.
//! Only a bundled app may use Notification Center, so `cargo run` does nothing here.

use std::collections::HashSet;
use std::future::Future;
use std::ptr::NonNull;
use std::sync::{LazyLock, Mutex, OnceLock};

use block2::DynBlock;
use hermes_core::{
    GatewayConfig,
    notifications::{
        KanbanNotificationText, PromptNotificationText, session_notification_thread_identifier,
    },
};
use objc2::{
    AnyThread, MainThreadMarker, define_class, msg_send, rc::Retained, runtime::NSObjectProtocol,
    runtime::ProtocolObject,
};
use objc2_app_kit::{NSApplication, NSRequestUserAttentionType};
use objc2_foundation::{NSArray, NSBundle, NSObject, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSettings, UNNotificationSound, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use tokio::sync::{
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    oneshot,
};

use crate::alert_counts::NotificationTarget;
use crate::settings_device::NotificationPermission;

/// The chat or Kanban task of a pressed notification.
static PRESSED: OnceLock<UnboundedSender<NotificationTarget>> = OnceLock::new();
/// Currently paused gateway IDs, checked by `willPresentNotification` to suppress late alerts (D2).
static PAUSED_GATEWAYS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

pub fn sync_paused_gateways(gateways: &[GatewayConfig]) {
    let mut paused = PAUSED_GATEWAYS.lock().unwrap_or_else(|e| e.into_inner());
    paused.clear();
    paused.extend(gateways.iter().filter(|g| g.paused).map(|g| g.id.clone()));
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "AngelosNotificationDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        // Without this, nothing shows while the app is in front: a chat not on screen still
        // needs saying.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            notification: &UNNotification,
            done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            let id = notification.request().identifier().to_string();
            let present = {
                let paused = PAUSED_GATEWAYS.lock().unwrap_or_else(|e| e.into_inner());
                crate::alert_counts::should_present_notification(&id, &paused)
            };
            let options = if present {
                UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound
            } else {
                UNNotificationPresentationOptions::empty()
            };
            done.call((options,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            let id = response.notification().request().identifier().to_string();
            if let (Some(target), Some(sender)) = (crate::alert_counts::notification_target(&id), PRESSED.get()) {
                let _ = sender.send(target);
            }
            done.call(());
        }
    }
);

fn bundled() -> bool {
    NSBundle::mainBundle().bundleIdentifier().is_some()
}

/// Presses on notifications, from here on.
pub fn presses() -> UnboundedReceiver<NotificationTarget> {
    let (sender, receiver) = unbounded_channel();
    let _ = PRESSED.set(sender);
    receiver
}

/// Takes presses on notifications from here on and, when `ask` (Settings ▸ Notifications is on),
/// asks macOS to let the app notify (its prompt shows once).
pub fn authorize(ask: bool) {
    if !bundled() {
        return;
    }
    let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(), init] };
    let center = UNUserNotificationCenter::currentNotificationCenter();
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // The centre holds its delegate weakly; this one lasts as long as the app.
    std::mem::forget(delegate);
    if ask {
        let _ = request_permission();
    }
}

/// Asks macOS to let the app notify; done once macOS has answered (at once after the first time).
pub fn request_permission() -> impl Future<Output = ()> {
    let (done, answered) = oneshot::channel::<()>();
    if bundled() {
        let done = Mutex::new(Some(done));
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert
                    | UNAuthorizationOptions::Sound
                    | UNAuthorizationOptions::Badge,
                &block2::RcBlock::new(move |_, _| {
                    if let Some(done) = done.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        let _ = done.send(());
                    }
                }),
            );
    }
    async move {
        let _ = answered.await;
    }
}

/// What macOS lets the app do now (Settings ▸ Notifications reads it each time it is shown).
pub fn permission() -> impl Future<Output = NotificationPermission> {
    let (send, answer) = oneshot::channel();
    if bundled() {
        let send = Mutex::new(Some(send));
        UNUserNotificationCenter::currentNotificationCenter()
            .getNotificationSettingsWithCompletionHandler(&block2::RcBlock::new(
                move |settings: NonNull<UNNotificationSettings>| {
                    let status = unsafe { settings.as_ref() }.authorizationStatus();
                    let permission = match status {
                        UNAuthorizationStatus::Denied => NotificationPermission::Denied,
                        UNAuthorizationStatus::NotDetermined => {
                            NotificationPermission::NotDetermined
                        }
                        _ => NotificationPermission::Allowed,
                    };
                    if let Some(send) = send.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        let _ = send.send(permission);
                    }
                },
            ));
    } else {
        let _ = send.send(NotificationPermission::Unbundled);
    }
    async move {
        answer
            .await
            .unwrap_or(NotificationPermission::NotDetermined)
    }
}

/// System Settings ▸ Notifications, at this app's entry.
pub fn settings_url() -> String {
    let id = NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
        .unwrap_or_default();
    format!("x-apple.systempreferences:com.apple.Notifications-Settings.extension?id={id}")
}

/// Whether Angelos is the app in front.
pub fn app_active() -> bool {
    MainThreadMarker::new()
        .is_some_and(|main| bundled() && NSApplication::sharedApplication(main).isActive())
}

fn post(id: &str, title: &str, subtitle: Option<&str>, body: &str, thread: &str, sound: bool) {
    if !bundled() {
        return;
    }
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    if let Some(subtitle) = subtitle {
        content.setSubtitle(&NSString::from_str(subtitle));
    }
    content.setBody(&NSString::from_str(body));
    content.setThreadIdentifier(&NSString::from_str(thread));
    if sound {
        content.setSound(Some(&UNNotificationSound::defaultSound()));
    }
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(id),
        &content,
        None,
    );
    UNUserNotificationCenter::currentNotificationCenter()
        .addNotificationRequest_withCompletionHandler(&request, None);
    request_attention();
}

pub fn show(id: &str, gateway: &str, session: &str, text: &PromptNotificationText, sound: bool) {
    let thread = session_notification_thread_identifier(gateway.to_owned(), session.to_owned());
    post(id, &text.title, text.subtitle.as_deref(), &text.body, &thread, sound);
}

pub fn show_kanban(id: &str, gateway: &str, board: &str, text: &KanbanNotificationText, sound: bool) {
    post(id, &text.title, text.subtitle.as_deref(), &text.body, &format!("kanban::{gateway}::{board}"), sound);
}

/// One bounce of the Dock icon when the app is behind another.
pub fn request_attention() {
    if let Some(main) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(main);
        if !app.isActive() {
            app.requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
        }
    }
}

pub fn remove(id: &str) {
    if bundled() {
        let ids = NSArray::from_retained_slice(&[NSString::from_str(id)]);
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.removePendingNotificationRequestsWithIdentifiers(&ids);
        center.removeDeliveredNotificationsWithIdentifiers(&ids);
    }
}

/// How many requests wait on the owner, on the Dock icon.
pub fn badge(waiting: usize) {
    let Some(main) = MainThreadMarker::new().filter(|_| bundled()) else {
        return;
    };
    let label = (waiting > 0).then(|| NSString::from_str(&waiting.to_string()));
    NSApplication::sharedApplication(main)
        .dockTile()
        .setBadgeLabel(label.as_deref());
}

#[cfg(test)]
mod tests {
    use super::*;

    // Registering checks each method against the protocol in a debug build.
    #[test]
    fn the_delegate_matches_its_protocol() {
        let _ = <Delegate as objc2::ClassType>::class();
    }

    #[test]
    fn a_pressed_notification_names_its_chat() {
        let id = hermes_core::notifications::prompt_notification_identifier(
            "home".into(),
            "abc".into(),
            "req-1".into(),
        );
        assert_eq!(
            crate::alert_counts::prompt_notification_chat(&id),
            Some(("home".into(), "abc".into()))
        );
        assert_eq!(crate::alert_counts::prompt_notification_chat("something else"), None);
    }
}
