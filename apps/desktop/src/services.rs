//! macOS Services provider (`Send to Angelos` in `Support/Info.plist` `NSServices`).
//!
//! Registers an `objc2` `AngelosServicesProvider` via `NSApp.setServicesProvider:` at startup,
//! reads file URLs, URLs, and plain text from the Services `NSPasteboard` on the main thread,
//! and hands the prepared `PendingDesktopShare` to the GPUI window queue.

#[cfg(target_os = "macos")]
mod macos {
    use std::{cell::RefCell, path::PathBuf};

    use objc2::{
        MainThreadMarker, MainThreadOnly, define_class, msg_send,
        rc::Retained,
        runtime::AnyObject,
    };
    use objc2_app_kit::{
        NSApplication, NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypeString,
        NSPasteboardTypeURL,
    };
    use objc2_foundation::{NSArray, NSObject, NSString, NSURL};

    use crate::share::{PasteboardShareInput, build_desktop_share, enqueue_share};

    thread_local! {
        static SERVICES_PROVIDER: RefCell<Option<Retained<AngelosServicesProvider>>> =
            const { RefCell::new(None) };
    }

    struct ServicesProviderIvars;

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "AngelosServicesProvider"]
        #[ivars = ServicesProviderIvars]
        struct AngelosServicesProvider;

        impl AngelosServicesProvider {
            #[unsafe(method(sendToAngelos:userData:error:))]
            fn send_to_angelos(
                &self,
                pboard: Option<&NSPasteboard>,
                _user_data: Option<&NSString>,
                _error: *mut *mut NSString,
            ) {
                let Some(pboard) = pboard else {
                    return;
                };
                let input = read_pasteboard(pboard);
                if let Some(pending) = build_desktop_share(input, 0) {
                    enqueue_share(pending);
                    if let Some(mtm) = MainThreadMarker::new() {
                        NSApplication::sharedApplication(mtm).activate();
                    }
                }
            }
        }
    );

    impl AngelosServicesProvider {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(ServicesProviderIvars);
            // SAFETY: Calling `NSObject`'s designated initializer on the main thread.
            unsafe { msg_send![super(this), init] }
        }
    }

    fn read_pasteboard(pboard: &NSPasteboard) -> PasteboardShareInput {
        let mut file_paths: Vec<PathBuf> = Vec::new();
        let mut urls: Vec<String> = Vec::new();

        // Multi-file Finder selections arrive on `NSFilenamesPboardType` as an `NSArray<NSString>`.
        let filenames_type = NSString::from_str("NSFilenamesPboardType");
        if let Some(plist) = pboard.propertyListForType(&filenames_type) {
            if let Ok(array) = plist.downcast::<NSArray<AnyObject>>() {
                for item in array.iter() {
                    if let Ok(path_str) = item.downcast::<NSString>() {
                        let p = PathBuf::from(path_str.to_string());
                        if !file_paths.contains(&p) {
                            file_paths.push(p);
                        }
                    }
                }
            }
        }

        // File URLs (`public.file-url`) across all pasteboard items, resolving file-reference URLs
        // (`file:///.file/id=...`) to real filesystem paths via `filePathURL()`.
        let file_url_type = unsafe { NSPasteboardTypeFileURL };
        if let Some(items) = pboard.pasteboardItems() {
            for item in items.iter() {
                if let Some(raw_file_url) = item.stringForType(file_url_type) {
                    if let Some(url) = NSURL::URLWithString(&raw_file_url) {
                        let resolved = url.filePathURL().unwrap_or(url);
                        if let Some(path) = resolved.path() {
                            let p = PathBuf::from(path.to_string());
                            if !file_paths.contains(&p) {
                                file_paths.push(p);
                            }
                        }
                    }
                }
            }
        } else if let Some(raw_file_url) = pboard.stringForType(file_url_type) {
            if let Some(url) = NSURL::URLWithString(&raw_file_url) {
                let resolved = url.filePathURL().unwrap_or(url);
                if let Some(path) = resolved.path() {
                    let p = PathBuf::from(path.to_string());
                    if !file_paths.contains(&p) {
                        file_paths.push(p);
                    }
                }
            }
        }

        // Web URL (`public.url`).
        if let Some(raw_url) = pboard.stringForType(unsafe { NSPasteboardTypeURL }) {
            let s = raw_url.to_string();
            let trimmed = s.trim();
            if !trimmed.is_empty() && !trimmed.starts_with("file://") {
                urls.push(trimmed.to_owned());
            }
        }

        // Plain text (`public.utf8-plain-text`).
        let text = pboard
            .stringForType(unsafe { NSPasteboardTypeString })
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty());

        PasteboardShareInput {
            file_paths,
            urls,
            text,
        }
    }

    pub fn install() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let provider = AngelosServicesProvider::new(mtm);
        let app = NSApplication::sharedApplication(mtm);
        unsafe {
            app.setServicesProvider(Some(&provider));
        }
        SERVICES_PROVIDER.with(|slot| {
            *slot.borrow_mut() = Some(provider);
        });
    }
}

/// Registers the macOS Services provider on startup (`NSApp.setServicesProvider:`).
pub fn install_services_provider() {
    #[cfg(target_os = "macos")]
    macos::install();
}
