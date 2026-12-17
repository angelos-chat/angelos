//! Plays a chat's video in a window of the app's own, with AVKit's controls (play and pause,
//! seeking, volume, full screen). One video plays at a time: opening another closes the first,
//! and closing the window stops the sound.

use std::{cell::RefCell, path::Path, ptr::NonNull};

use block2::RcBlock;
use objc2::{
    msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;

#[link(name = "AVKit", kind = "framework")]
unsafe extern "C" {}
#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

struct Open {
    window: Retained<AnyObject>,
    player: Retained<AnyObject>,
    observer: Retained<AnyObject>,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

/// The largest the window opens at; it can be made larger.
const MAX_WIDTH: f64 = 960.;
const MAX_HEIGHT: f64 = 600.;

fn class(name: &std::ffi::CStr) -> Result<&'static AnyClass, String> {
    AnyClass::get(name).ok_or_else(|| format!("{} is missing.", name.to_string_lossy()))
}

/// Opens `file` in the player window and starts it. `width` and `height` give its shape.
pub fn play(file: &Path, title: &str, width: f32, height: f32) -> Result<(), String> {
    close();
    let scale = (MAX_WIDTH / width as f64)
        .min(MAX_HEIGHT / height as f64)
        .min(1.);
    let size = CGSize::new(
        (width as f64 * scale).max(320.),
        (height as f64 * scale).max(180.),
    );
    let frame = CGRect::new(CGPoint::new(0., 0.), size);
    unsafe {
        let path = NSString::from_str(&file.to_string_lossy());
        let url: Option<Retained<AnyObject>> =
            msg_send![class(c"NSURL")?, fileURLWithPath: &*path];
        let url = url.ok_or("This video has no address.")?;
        let player: Option<Retained<AnyObject>> =
            msg_send![class(c"AVPlayer")?, playerWithURL: &*url];
        let player = player.ok_or("The player did not start.")?;

        let view: Allocated<AnyObject> = msg_send![class(c"AVPlayerView")?, alloc];
        let view: Retained<AnyObject> = msg_send![view, initWithFrame: frame];
        let _: () = msg_send![&*view, setPlayer: &*player];
        let _: () = msg_send![&*view, setShowsFullScreenToggleButton: Bool::YES];

        // Titled, closable, miniaturizable and resizable.
        let style: usize = 1 | 2 | 4 | 8;
        let window: Allocated<AnyObject> = msg_send![class(c"NSWindow")?, alloc];
        let window: Retained<AnyObject> = msg_send![
            window,
            initWithContentRect: frame,
            styleMask: style,
            backing: 2usize,
            defer: Bool::NO
        ];
        let _: () = msg_send![&*window, setReleasedWhenClosed: Bool::NO];
        let _: () = msg_send![&*window, setTitle: &*NSString::from_str(title)];
        let _: () = msg_send![&*window, setContentView: &*view];
        let _: () = msg_send![&*window, setContentAspectRatio: size];
        let _: () = msg_send![&*window, center];
        let _: () = msg_send![&*window, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];

        // The red button stops the sound too.
        let stopped = player.clone();
        let block = RcBlock::new(move |_: NonNull<AnyObject>| {
            let _: () = msg_send![&*stopped, pause];
        });
        let center: Retained<AnyObject> =
            msg_send![class(c"NSNotificationCenter")?, defaultCenter];
        let observer: Retained<AnyObject> = msg_send![
            &*center,
            addObserverForName: &*NSString::from_str("NSWindowWillCloseNotification"),
            object: &*window,
            queue: std::ptr::null::<AnyObject>(),
            usingBlock: &*block
        ];

        let _: () = msg_send![&*player, play];
        OPEN.with(|open| {
            *open.borrow_mut() = Some(Open {
                window,
                player,
                observer,
            })
        });
    }
    Ok(())
}

/// Stops and closes the open video, if any.
pub fn close() {
    let Some(open) = OPEN.with(|open| open.borrow_mut().take()) else {
        return;
    };
    unsafe {
        let _: () = msg_send![&*open.player, pause];
        if let Some(center) = AnyClass::get(c"NSNotificationCenter") {
            let center: Retained<AnyObject> = msg_send![center, defaultCenter];
            let _: () = msg_send![&*center, removeObserver: &*open.observer];
        }
        let _: () = msg_send![&*open.window, close];
    }
}

/// The player window's number, for a developer's screenshot of it.
#[cfg(feature = "snapshots")]
pub fn window_number() -> Option<isize> {
    OPEN.with(|open| {
        let open = open.borrow();
        let open = open.as_ref()?;
        Some(unsafe { msg_send![&*open.window, windowNumber] })
    })
}

/// Whether the open video loaded (1 is ready, 2 failed) and its playback rate, for a developer.
#[cfg(feature = "snapshots")]
pub fn status() -> Option<(isize, f32)> {
    OPEN.with(|open| {
        let open = open.borrow();
        let open = open.as_ref()?;
        unsafe {
            let item: Option<Retained<AnyObject>> = msg_send![&*open.player, currentItem];
            let status: isize = msg_send![&*item?, status];
            let rate: f32 = msg_send![&*open.player, rate];
            Some((status, rate))
        }
    })
}
