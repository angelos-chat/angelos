//! Native macOS `NSPasteboard` reader for the P2P add-gateway form (D9 / E1 / Codex P2).
//!
//! Security & boundedness properties:
//! - Never routes through GPUI's `read_from_clipboard()` (which copies and hashes raw image bytes
//!   with no size limit whenever text is absent or unreadable).
//! - Reads plain text strictly via `-[NSPasteboard stringForType:NSPasteboardTypeString]`, which
//!   fetches only string representations and never materializes image payloads, enforcing
//!   `MAX_CLIPBOARD_TEXT_BYTES` before copying into Rust `String` memory.
//! - Decides Finder files vs valid-Hermes text vs bounded image vs fallback text in ONE single
//!   native read sequence on the main thread inside `@autoreleasepool`, guarded by
//!   `-[NSPasteboard changeCount]` so concurrent pasteboard mutations never mix snapshots.
//! - Image representations check `NSData::length() <= MAX_IMAGE_BYTES` and leading 8 magic bytes
//!   before copying into Rust `Vec<u8>` memory, rejecting disallowed image UTIs from type metadata
//!   with zero `dataForType:` calls.

#![cfg(target_os = "macos")]

use std::{
    cell::RefCell,
    ffi::c_void,
    path::PathBuf,
    ptr::NonNull,
    time::{SystemTime, UNIX_EPOCH},
};

use objc2::{
    MainThreadMarker, Message,
    rc::{Retained, autoreleasepool},
};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardType, NSPasteboardTypePNG, NSPasteboardTypeString,
    NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSArray, NSData, NSString};

use super::qr_image::{
    BoundedPasteboardSource, BoundedPasteboardText, MAX_CLIPBOARD_TEXT_BYTES, P2pPasteboardPayload,
    read_p2p_pasteboard_from_source,
};

/// Upper bound on path entries read from `NSFilenamesPboardType` (the P2P form only accepts 1 file
/// at a time, so 2 entries already distinguishes single-file from multi-file paste).
const MAX_CLIPBOARD_FILENAMES: usize = 2;
/// Upper bound on UTF-16 code units per file path entry from `NSFilenamesPboardType`.
const MAX_CLIPBOARD_FILENAME_UTF16: usize = 32_768;

fn pasteboard_type_for_uti(uti: &str) -> Retained<NSPasteboardType> {
    match uti {
        "public.png" => unsafe { NSPasteboardTypePNG }.retain(),
        "public.tiff" => unsafe { NSPasteboardTypeTIFF }.retain(),
        "public.utf8-plain-text" => unsafe { NSPasteboardTypeString }.retain(),
        other => NSString::from_str(other),
    }
}

/// Read UTF-8 plain text strictly via `-[NSPasteboard stringForType:NSPasteboardTypeString]`,
/// enforcing `max_bytes` before allocating a Rust `String`.
fn read_ns_string_bounded(pb: &NSPasteboard, max_bytes: usize) -> BoundedPasteboardText {
    let text_type = unsafe { NSPasteboardTypeString };
    let Some(ns_str) = pb.stringForType(text_type) else {
        return BoundedPasteboardText::None;
    };
    // Every UTF-16 code unit encodes to >= 1 UTF-8 byte (surrogate pairs of 2 UTF-16 units encode
    // to 4 UTF-8 bytes), so `len_utf16() > max_bytes` rejects giant strings in O(1) before scanning
    // UTF-8 length or allocating Rust memory.
    if ns_str.len_utf16() > max_bytes || ns_str.len() > max_bytes {
        return BoundedPasteboardText::TooLarge;
    }
    let text = ns_str.to_string();
    if text.len() > max_bytes {
        return BoundedPasteboardText::TooLarge;
    }
    BoundedPasteboardText::Text(text)
}

fn read_ns_filenames(pb: &NSPasteboard, types: &NSArray<NSPasteboardType>) -> Vec<PathBuf> {
    let filenames_type = NSString::from_str("NSFilenamesPboardType");
    if !types.containsObject(&filenames_type) {
        return Vec::new();
    }
    let Some(plist) = pb.propertyListForType(&filenames_type) else {
        return Vec::new();
    };
    let Some(array) = plist.downcast_ref::<NSArray>() else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for item in array {
        if let Some(ns_str) = item.downcast_ref::<NSString>()
            && ns_str.len_utf16() <= MAX_CLIPBOARD_FILENAME_UTF16
        {
            let path = ns_str.to_string();
            if !path.is_empty() {
                paths.push(PathBuf::from(path));
                if paths.len() >= MAX_CLIPBOARD_FILENAMES {
                    break;
                }
            }
        }
    }
    paths
}

struct NSPasteboardSource<'a> {
    pb: &'a NSPasteboard,
    change_count: isize,
    types: &'a NSArray<NSPasteboardType>,
    /// Cache the most recently fetched `NSData` for a UTI so `byte_len`, `read_header`, and
    /// `copy_bytes` operate on the same pasteboard object without repeated `dataForType:` IPC.
    cached: RefCell<Option<(String, Retained<NSData>)>>,
}

impl<'a> NSPasteboardSource<'a> {
    fn new(pb: &'a NSPasteboard, change_count: isize, types: &'a NSArray<NSPasteboardType>) -> Self {
        Self {
            pb,
            change_count,
            types,
            cached: RefCell::new(None),
        }
    }

    fn with_data<R>(&self, uti: &str, f: impl FnOnce(&NSData) -> R) -> Option<R> {
        {
            let cache = self.cached.borrow();
            if let Some((cached_uti, data)) = cache.as_ref()
                && cached_uti == uti
            {
                return Some(f(data));
            }
        }
        if self.pb.changeCount() != self.change_count {
            return None;
        }
        let pb_type = pasteboard_type_for_uti(uti);
        if !self.types.containsObject(&pb_type) {
            return None;
        }
        let data = self.pb.dataForType(&pb_type)?;
        let out = f(&data);
        *self.cached.borrow_mut() = Some((uti.to_owned(), data));
        Some(out)
    }
}

impl BoundedPasteboardSource for NSPasteboardSource<'_> {
    fn has_type(&self, uti: &str) -> bool {
        let pb_type = pasteboard_type_for_uti(uti);
        self.types.containsObject(&pb_type)
    }

    fn read_filenames(&self) -> Vec<PathBuf> {
        if self.pb.changeCount() != self.change_count {
            return Vec::new();
        }
        read_ns_filenames(self.pb, self.types)
    }

    fn read_text_bounded(&self, max_bytes: usize) -> BoundedPasteboardText {
        read_ns_string_bounded(self.pb, max_bytes)
    }

    fn byte_len(&self, uti: &str) -> Option<usize> {
        self.with_data(uti, |data| data.length())
    }

    fn read_header(&self, uti: &str, buf: &mut [u8; 8]) -> usize {
        self.with_data(uti, |data| {
            let n = data.length().min(buf.len());
            if n > 0 {
                // SAFETY: `buf` is a valid 8-byte stack buffer and `n <= buf.len()`.
                let ptr = NonNull::from(&mut buf[0]).cast::<c_void>();
                unsafe { data.getBytes_length(ptr, n) };
            }
            n
        })
        .unwrap_or(0)
    }

    fn copy_bytes(&self, uti: &str) -> Option<Vec<u8>> {
        self.with_data(uti, |data| data.to_vec())
    }
}

/// Read plain text natively via `-[NSPasteboard stringForType:NSPasteboardTypeString]` with a
/// strict byte cap, without touching image representations or GPUI's pasteboard reader.
///
/// Used when a text field (`Gateway name`, `Operator name`, or `Invite code or QR`) has keyboard
/// focus on the P2P add-gateway form. Must be called on the main thread.
pub fn read_text_bounded(max_bytes: usize) -> BoundedPasteboardText {
    if MainThreadMarker::new().is_none() {
        return BoundedPasteboardText::None;
    }
    autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        read_ns_string_bounded(&pb, max_bytes)
    })
}

/// Read Finder files, bounded plain text (`stringForType:NSPasteboardTypeString`), or bounded
/// QR image bytes from the macOS general pasteboard in ONE native read sequence (never calling
/// GPUI's `read_from_clipboard()`).
///
/// Used when the P2P add-gateway form itself (or no text field) has focus, or when the user
/// clicks the Paste button. Must be called on the main thread.
pub fn read_p2p_pasteboard() -> P2pPasteboardPayload {
    if MainThreadMarker::new().is_none() {
        return P2pPasteboardPayload::Empty;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        let change_count = pb.changeCount();
        let Some(types) = pb.types() else {
            return P2pPasteboardPayload::Empty;
        };
        let source = NSPasteboardSource::new(&pb, change_count, &types);
        read_p2p_pasteboard_from_source(&source, MAX_CLIPBOARD_TEXT_BYTES, now)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compile-time ABI/signature verification checked by `check-macos-native.sh` against
    /// `aarch64-apple-darwin` for every public pasteboard entrypoint called by `settings/mod.rs`.
    #[test]
    fn native_pasteboard_signatures_typecheck() {
        let _: fn(usize) -> BoundedPasteboardText = read_text_bounded;
        let _: fn() -> P2pPasteboardPayload = read_p2p_pasteboard;
    }
}
