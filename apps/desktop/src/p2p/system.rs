//! macOS sleep, wake, and `NWPathMonitor` network-path events for the P2P lifecycle.
//!
//! Sleep/wake comes from `NSWorkspace`'s notification centre. Network changes use macOS
//! `Network.framework` (`nw_path_monitor_t`) started on demand only while at least one P2P
//! gateway is configured, avoiding background polling timers.

use std::{
    ffi::{c_char, c_void},
    ptr::NonNull,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use block2::RcBlock;
use objc2::{msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::NSString;

#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_path_monitor_create() -> *mut c_void;
    fn nw_path_monitor_set_update_handler(monitor: *mut c_void, handler: *const c_void);
    fn nw_path_monitor_set_queue(monitor: *mut c_void, queue: *mut c_void);
    fn nw_path_monitor_start(monitor: *mut c_void);
    fn nw_path_monitor_cancel(monitor: *mut c_void);
    fn nw_release(object: *mut c_void);
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
    fn dispatch_release(object: *mut c_void);
}

struct NetworkMonitor {
    monitor: *mut c_void,
    queue: *mut c_void,
}

// `nw_path_monitor_t` and `dispatch_queue_t` are thread-safe opaque C handles; all lifecycle
// operations on `NetworkMonitor` are serialized by `MONITOR`.
unsafe impl Send for NetworkMonitor {}

static MONITOR: Mutex<Option<NetworkMonitor>> = Mutex::new(None);

/// Starts listening for macOS sleep/wake notifications. Observers last as long as the app.
pub fn observe() {
    let workspace = NSWorkspace::sharedWorkspace();
    let notifications = [
        ("NSWorkspaceWillSleepNotification", true),
        ("NSWorkspaceDidWakeNotification", false),
    ];
    unsafe {
        let center: Retained<AnyObject> = msg_send![&*workspace, notificationCenter];
        for (name, asleep) in notifications {
            let block = RcBlock::new(move |_: NonNull<AnyObject>| {
                if asleep {
                    super::lifecycle::sleep();
                } else {
                    super::lifecycle::wake();
                }
            });
            let observer: Retained<AnyObject> = msg_send![
                &*center,
                addObserverForName: &*NSString::from_str(name),
                object: std::ptr::null::<AnyObject>(),
                queue: std::ptr::null::<AnyObject>(),
                usingBlock: &*block
            ];
            std::mem::forget(observer);
        }
    }
}

/// Starts or stops `NWPathMonitor` based on whether any P2P gateways exist (or on app quit).
pub fn set_network_monitoring(enabled: bool) {
    let mut guard = MONITOR.lock().unwrap_or_else(PoisonError::into_inner);
    if enabled {
        if guard.is_some() {
            return;
        }
        unsafe {
            let queue = dispatch_queue_create(
                c"tech.route.macos.angelos.p2p-network".as_ptr(),
                std::ptr::null(),
            );
            if queue.is_null() {
                return;
            }
            let monitor = nw_path_monitor_create();
            if monitor.is_null() {
                dispatch_release(queue);
                return;
            }
            let saw_initial = Arc::new(AtomicBool::new(false));
            let handler = RcBlock::new(move |_path: *mut c_void| {
                // `NWPathMonitor` immediately delivers the current path when started; only notify
                // the core on subsequent transitions.
                if saw_initial.swap(true, Ordering::SeqCst) {
                    super::lifecycle::on_network_changed();
                }
            });
            nw_path_monitor_set_update_handler(monitor, RcBlock::as_ptr(&handler).cast::<c_void>());
            nw_path_monitor_set_queue(monitor, queue);
            nw_path_monitor_start(monitor);
            *guard = Some(NetworkMonitor { monitor, queue });
        }
    } else if let Some(active) = guard.take() {
        unsafe {
            nw_path_monitor_cancel(active.monitor);
            nw_release(active.monitor);
            dispatch_release(active.queue);
        }
    }
}
