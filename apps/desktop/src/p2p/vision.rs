//! macOS Apple Vision (`VNDetectBarcodesRequest`) QR detection fallback and bounded clipboard
//! TIFF-to-PNG conversion (D9 / E1).
//!
//! - Apple Vision fallback is strictly limited to PNG and JPEG inputs (verified by magic bytes AND
//!   ImageIO container type) and invoked only when `rqrr` finds no QR code. Enforces the same
//!   per-format pixel caps (`<= 8192×8192` for PNG; `<= 24 MP` and `<= 8192` per side for JPEG)
//!   via ImageIO header inspection before Vision decodes pixels.
//! - When only TIFF is available on the macOS pasteboard (read by `pasteboard.rs`), converts it to
//!   PNG via ImageIO + `NSBitmapImageRep` after verifying TIFF properties against the pixel caps
//!   before conversion.
//! - Runs strictly in memory inside `@autoreleasepool` so AppKit/Vision buffers and decoded
//!   payload `NSString`s never linger, and never logs or persists image bytes or QR strings.

#![cfg(target_os = "macos")]

use std::{
    ffi::c_void,
    ptr::{self, NonNull},
    sync::{
        Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use objc2::{
    AnyThread, Message,
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSBitmapImageRepPropertyKey};
use objc2_core_foundation::{CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_foundation::{NSArray, NSData, NSDictionary};
use objc2_vision::{
    VNBarcodeSymbologyQR, VNDetectBarcodesRequest, VNImageOption, VNImageRequestHandler, VNRequest,
};
use zeroize::Zeroize;

use super::qr_image::{
    AllowedQrImageFormat, FallbackError, MAX_IMAGE_BYTES, MAX_IMAGE_DIMENSION,
    MAX_NON_COOPERATIVE_IMAGE_PIXELS, QrImageError, is_tiff_magic, sniff_allowed_qr_image_format,
};

/// Maximum number of images/IFDs accepted in a macOS clipboard-only TIFF (covers 1x + 2x Retina
/// representations while rejecting pathological multi-page TIFFs).
const MAX_CLIPBOARD_TIFF_PAGES: usize = 4;
/// Maximum bit depth per channel accepted when converting a clipboard-only TIFF to PNG.
const MAX_CLIPBOARD_TIFF_DEPTH: i64 = 16;

struct SendableVisionRequest(Retained<VNRequest>);

// SAFETY: Apple's Vision framework documents `-[VNRequest cancel]` as thread-safe and intended to
// be invoked from another thread while `performRequests:error:` executes synchronously.
unsafe impl Send for SendableVisionRequest {}

impl SendableVisionRequest {
    fn cancel(&self) {
        unsafe { self.0.cancel() };
    }
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    static kCGImagePropertyPixelWidth: &'static CFString;
    static kCGImagePropertyPixelHeight: &'static CFString;
    static kCGImagePropertyDepth: &'static CFString;

    fn CGImageSourceCreateWithData(data: &CFData, options: *const CFDictionary) -> *const CFType;
    fn CGImageSourceGetType(isrc: &CFType) -> *const CFString;
    fn CGImageSourceGetCount(isrc: &CFType) -> usize;
    fn CGImageSourceCopyPropertiesAtIndex(
        isrc: &CFType,
        index: usize,
        options: *const CFDictionary,
    ) -> *const CFDictionary;
}

fn imageio_source_type(source: &CFType) -> Option<String> {
    let raw = unsafe { CGImageSourceGetType(source) };
    let ptr = NonNull::new(raw.cast_mut())?;
    // SAFETY: `CGImageSourceGetType` returns a borrowed `CFString` valid while `source` is alive.
    Some(unsafe { ptr.as_ref() }.to_string())
}

fn read_cf_i64(props: &CFDictionary, key: &'static CFString) -> Option<i64> {
    let raw_val = unsafe { props.value(ptr::from_ref(key).cast::<c_void>()) };
    let val_ptr = NonNull::new(raw_val.cast_mut().cast::<CFType>())?;
    // SAFETY: `CFDictionaryGetValue` returns a borrowed pointer valid while `props` is alive.
    let val = unsafe { val_ptr.as_ref() };
    let num = val.downcast_ref::<CFNumber>()?;
    num.as_i64()
}

fn read_cf_positive_u64(props: &CFDictionary, key: &'static CFString) -> Option<u64> {
    let dim = read_cf_i64(props, key)?;
    (dim > 0).then_some(dim as u64)
}

/// Inspect PNG/JPEG container type and dimensions from headers using ImageIO without decoding
/// pixel buffers. Enforces `<= 8192×8192` for PNG and `<= 24 MP` (`<= 8192` per side) for JPEG.
fn check_imageio_bounds(
    bytes: &[u8],
    format: AllowedQrImageFormat,
) -> Result<(), FallbackError> {
    let cf_data = CFData::from_bytes(bytes);
    let raw_src = unsafe { CGImageSourceCreateWithData(&cf_data, ptr::null()) };
    let Some(src_ptr) = NonNull::new(raw_src.cast_mut()) else {
        return Err(FallbackError::Unavailable);
    };
    // SAFETY: `CGImageSourceCreateWithData` returns a +1 Core Foundation object.
    let source = unsafe { CFRetained::<CFType>::from_raw(src_ptr) };

    let expected_uti = match format {
        AllowedQrImageFormat::Png => "public.png",
        AllowedQrImageFormat::Jpeg => "public.jpeg",
    };
    if imageio_source_type(&source).as_deref() != Some(expected_uti) {
        return Err(FallbackError::UnsupportedFormat);
    }
    if unsafe { CGImageSourceGetCount(&source) } == 0 {
        return Err(FallbackError::Unavailable);
    }

    let raw_props = unsafe { CGImageSourceCopyPropertiesAtIndex(&source, 0, ptr::null()) };
    let Some(props_ptr) = NonNull::new(raw_props.cast_mut()) else {
        return Err(FallbackError::Unavailable);
    };
    // SAFETY: `CGImageSourceCopyPropertiesAtIndex` returns a +1 Core Foundation dictionary.
    let props = unsafe { CFRetained::<CFDictionary>::from_raw(props_ptr) };

    let Some(w) = read_cf_positive_u64(&props, unsafe { kCGImagePropertyPixelWidth }) else {
        return Err(FallbackError::Unavailable);
    };
    let Some(h) = read_cf_positive_u64(&props, unsafe { kCGImagePropertyPixelHeight }) else {
        return Err(FallbackError::Unavailable);
    };
    if w > u64::from(MAX_IMAGE_DIMENSION)
        || h > u64::from(MAX_IMAGE_DIMENSION)
        || w.saturating_mul(h) > format.max_pixels()
    {
        return Err(FallbackError::DimensionsTooLarge);
    }
    Ok(())
}

/// Safely convert a macOS clipboard-only TIFF payload into PNG bytes via ImageIO property
/// validation + `NSBitmapImageRep::representationUsingType_properties(PNG, {})`.
///
/// Inspects ImageIO container type (`public.tiff`), page count (`1..=4`), pixel dimensions
/// (`<= 8192` per side and `<= 24 MP` across every IFD/page), and channel bit depth (`<= 16`)
/// strictly BEFORE instantiating `NSBitmapImageRep` or decoding pixels, and re-verifies
/// `NSBitmapImageRep` dimensions before encoding PNG.
pub fn convert_clipboard_tiff_to_png(
    tiff_bytes: &[u8],
    remaining_budget: Duration,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, QrImageError> {
    autoreleasepool(|_| {
        let started = Instant::now();
        if remaining_budget.is_zero() || cancel.load(Ordering::Acquire) {
            return Err(QrImageError::TimedOut);
        }
        if tiff_bytes.len() > MAX_IMAGE_BYTES {
            return Err(QrImageError::FileTooLarge);
        }
        if !is_tiff_magic(tiff_bytes) {
            return Err(QrImageError::UnsupportedFormat);
        }

        let cf_data = CFData::from_bytes(tiff_bytes);
        let raw_src = unsafe { CGImageSourceCreateWithData(&cf_data, ptr::null()) };
        let Some(src_ptr) = NonNull::new(raw_src.cast_mut()) else {
            return Err(QrImageError::UnsupportedFormat);
        };
        // SAFETY: `CGImageSourceCreateWithData` returns a +1 Core Foundation object.
        let source = unsafe { CFRetained::<CFType>::from_raw(src_ptr) };

        if imageio_source_type(&source).as_deref() != Some("public.tiff") {
            return Err(QrImageError::UnsupportedFormat);
        }
        let count = unsafe { CGImageSourceGetCount(&source) };
        if count == 0 || count > MAX_CLIPBOARD_TIFF_PAGES {
            return Err(QrImageError::UnsupportedFormat);
        }

        for idx in 0..count {
            if cancel.load(Ordering::Acquire) || started.elapsed() > remaining_budget {
                return Err(QrImageError::TimedOut);
            }
            let raw_props = unsafe { CGImageSourceCopyPropertiesAtIndex(&source, idx, ptr::null()) };
            let Some(props_ptr) = NonNull::new(raw_props.cast_mut()) else {
                return Err(QrImageError::UnsupportedFormat);
            };
            // SAFETY: `CGImageSourceCopyPropertiesAtIndex` returns a +1 Core Foundation dictionary.
            let props = unsafe { CFRetained::<CFDictionary>::from_raw(props_ptr) };

            let Some(w) = read_cf_positive_u64(&props, unsafe { kCGImagePropertyPixelWidth })
            else {
                return Err(QrImageError::UnsupportedFormat);
            };
            let Some(h) = read_cf_positive_u64(&props, unsafe { kCGImagePropertyPixelHeight })
            else {
                return Err(QrImageError::UnsupportedFormat);
            };
            if w > u64::from(MAX_IMAGE_DIMENSION)
                || h > u64::from(MAX_IMAGE_DIMENSION)
                || w.saturating_mul(h) > MAX_NON_COOPERATIVE_IMAGE_PIXELS
            {
                return Err(QrImageError::DimensionsTooLarge);
            }
            if let Some(depth) = read_cf_i64(&props, unsafe { kCGImagePropertyDepth })
                && (depth <= 0 || depth > MAX_CLIPBOARD_TIFF_DEPTH)
            {
                return Err(QrImageError::UnsupportedFormat);
            }
        }

        if cancel.load(Ordering::Acquire) || started.elapsed() > remaining_budget {
            return Err(QrImageError::TimedOut);
        }

        let ns_data = NSData::with_bytes(tiff_bytes);
        let Some(rep) = NSBitmapImageRep::imageRepWithData(&ns_data) else {
            return Err(QrImageError::UnsupportedFormat);
        };
        let rep_w = rep.pixelsWide();
        let rep_h = rep.pixelsHigh();
        if rep_w <= 0 || rep_h <= 0 {
            return Err(QrImageError::UnsupportedFormat);
        }
        let (rep_w, rep_h) = (rep_w as u64, rep_h as u64);
        if rep_w > u64::from(MAX_IMAGE_DIMENSION)
            || rep_h > u64::from(MAX_IMAGE_DIMENSION)
            || rep_w.saturating_mul(rep_h) > MAX_NON_COOPERATIVE_IMAGE_PIXELS
        {
            return Err(QrImageError::DimensionsTooLarge);
        }
        let bps = rep.bitsPerSample() as i64;
        let spp = rep.samplesPerPixel() as i64;
        if !(1..=MAX_CLIPBOARD_TIFF_DEPTH).contains(&bps) || !(1..=5).contains(&spp) {
            return Err(QrImageError::UnsupportedFormat);
        }

        if cancel.load(Ordering::Acquire) || started.elapsed() > remaining_budget {
            return Err(QrImageError::TimedOut);
        }

        let props: Retained<NSDictionary<NSBitmapImageRepPropertyKey, AnyObject>> =
            NSDictionary::new();
        let Some(png_data) = (unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
        }) else {
            return Err(QrImageError::UnsupportedFormat);
        };

        if cancel.load(Ordering::Acquire) || started.elapsed() > remaining_budget {
            return Err(QrImageError::TimedOut);
        }
        if png_data.len() > MAX_IMAGE_BYTES {
            return Err(QrImageError::FileTooLarge);
        }
        let png_bytes = png_data.to_vec();
        if sniff_allowed_qr_image_format(&png_bytes) != Some(AllowedQrImageFormat::Png) {
            return Err(QrImageError::UnsupportedFormat);
        }
        Ok(png_bytes)
    })
}

/// Detect QR code payload strings in PNG/JPEG `bytes` using Apple Vision `VNDetectBarcodesRequest`
/// restricted strictly to `VNBarcodeSymbologyQR`.
///
/// Rejects any non-PNG/non-JPEG payload before calling ImageIO or Vision. Runs inside the bounded
/// QR decode worker pool and actively invokes `-[VNRequest cancel]` from a scoped watchdog when
/// `cancel` is set or `remaining_budget` expires (Codex 2).
pub fn detect_qr_in_image_bytes(
    bytes: &[u8],
    remaining_budget: Duration,
    cancel: &AtomicBool,
) -> Result<Vec<String>, FallbackError> {
    autoreleasepool(|_| {
        let started = Instant::now();
        if remaining_budget.is_zero() || cancel.load(Ordering::Acquire) {
            return Err(FallbackError::TimedOut);
        }
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(FallbackError::Unavailable);
        }
        let Some(format) = sniff_allowed_qr_image_format(bytes) else {
            return Err(FallbackError::UnsupportedFormat);
        };
        check_imageio_bounds(bytes, format)?;
        if cancel.load(Ordering::Acquire) || started.elapsed() > remaining_budget {
            return Err(FallbackError::TimedOut);
        }

        let Some(qr_symbology) = (unsafe { VNBarcodeSymbologyQR }) else {
            return Err(FallbackError::Unavailable);
        };

        let request = unsafe { VNDetectBarcodesRequest::new() };
        let symbologies = NSArray::from_slice(&[qr_symbology]);
        unsafe { request.setSymbologies(&symbologies) };

        let ns_data = NSData::with_bytes(bytes);
        let options: Retained<NSDictionary<VNImageOption, AnyObject>> = NSDictionary::new();
        let handler = VNImageRequestHandler::initWithData_options(
            VNImageRequestHandler::alloc(),
            &ns_data,
            &options,
        );

        let base_request: &VNRequest = request.as_ref();
        let requests = NSArray::from_slice(&[base_request]);
        let cancel_request = SendableVisionRequest(base_request.retain());
        let done = (Mutex::new(false), Condvar::new());

        let perform_ok = std::thread::scope(|scope| {
            let done_ref = &done;
            let _watchdog = scope.spawn(move || {
                let (lock, cvar) = done_ref;
                let mut finished = lock.lock().unwrap_or_else(PoisonError::into_inner);
                while !*finished {
                    if cancel.load(Ordering::Acquire) || started.elapsed() >= remaining_budget {
                        cancel_request.cancel();
                        break;
                    }
                    let left = remaining_budget.saturating_sub(started.elapsed());
                    let wait = left.min(Duration::from_millis(25));
                    if wait.is_zero() {
                        cancel_request.cancel();
                        break;
                    }
                    let (guard, _) = cvar
                        .wait_timeout(finished, wait)
                        .unwrap_or_else(PoisonError::into_inner);
                    finished = guard;
                }
            });

            struct SignalDone<'a>(&'a (Mutex<bool>, Condvar));
            impl Drop for SignalDone<'_> {
                fn drop(&mut self) {
                    let (lock, cvar) = self.0;
                    *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
                    cvar.notify_one();
                }
            }

            let _signal = SignalDone(&done);
            handler.performRequests_error(&requests).is_ok()
        });

        if cancel.load(Ordering::Acquire) || started.elapsed() > remaining_budget {
            return Err(FallbackError::TimedOut);
        }
        if !perform_ok {
            return Err(FallbackError::Unavailable);
        }

        let mut payloads: Vec<String> = Vec::new();
        if let Some(results) = unsafe { request.results() } {
            for observation in results.iter() {
                if cancel.load(Ordering::Acquire) || started.elapsed() > remaining_budget {
                    for s in &mut payloads {
                        s.zeroize();
                    }
                    return Err(FallbackError::TimedOut);
                }
                if let Some(payload) = unsafe { observation.payloadStringValue() } {
                    let text = payload.to_string();
                    if !text.is_empty() {
                        payloads.push(text);
                    }
                }
            }
        }
        Ok(payloads)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compile-time ABI/signature verification checked by `check-macos-native.sh` against
    /// `aarch64-apple-darwin` for every public Vision entrypoint called by `p2p/mod.rs`.
    #[test]
    fn native_vision_signatures_typecheck() {
        let _: fn(&[u8], Duration, &AtomicBool) -> Result<Vec<u8>, QrImageError> =
            convert_clipboard_tiff_to_png;
        let _: fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError> =
            detect_qr_in_image_bytes;
    }
}
