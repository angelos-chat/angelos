//! In-memory QR image decoding for Hermes P2P pairing (D3 / D9 / E1).
//!
//! Security and hygiene properties:
//! - Strictly in-memory: never writes pasted images, decoded frames, or secrets to `$TMPDIR` or
//!   any media cache.
//! - Enforces bounded input size (`<= 16 MiB`), strict format allowlist (**PNG and JPEG only**,
//!   sniffed from magic bytes, never file extensions — WebP, GIF, TIFF, BMP, HEIC, and all other
//!   containers are rejected immediately before decoding), bounded pixel dimensions
//!   (`<= 8192×8192` for cooperatively cancellable PNG; `<= 24 MP` and `<= 8192` per side for
//!   non-cooperative JPEG, rejected from headers before pixel decoding), bounded decoder memory
//!   allocation, and a real wall-clock budget enforced on a bounded worker thread with cooperative
//!   cancellation between passes so pathological inputs never hang the caller.
//! - Ties import admission to actual worker exit: while any timed-out or cancelled worker is still
//!   draining, new imports immediately fail with `PreviousDecodeStillFinishing` instead of piling
//!   up across worker slots; slots are freed only when the worker exits.
//! - Validates `metadata(path).is_file()` before opening AND opens with `O_NONBLOCK` + post-open
//!   fd `metadata().is_file()` inside the bounded worker so FIFOs / device nodes never block.
//! - Converts RGBA/LumaA/RGB images to grayscale in-place (compositing alpha over white) without
//!   cloning 256 MiB buffers, and scans a downscaled (`<= 2048`) pass first to bound work and
//!   peak memory.
//! - Runs both a normal grayscale pass and an inverted grayscale pass (for dark-background
//!   terminals / inverted QR screenshots), wrapped in `catch_unwind`. A valid normal-pass hit is
//!   never discarded when the inverted pass hits the time budget.
//! - Stores all intermediate decoded QR payloads in `Zeroizing<String>` so bearer secrets are
//!   zeroized on every normal, timeout, cancellation, and unwind exit path.
//! - When multiple distinct valid Hermes invites appear in the same image (e.g. a scrollback
//!   screenshot containing two invites), returns `QrDecodeResult::Multiple` so the user must
//!   explicitly select one rather than silently picking an arbitrary invite.
//! - Never logs or echoes raw QR payloads, raw URLs, or file contents in errors or `Debug` output.
//! - Compiled into `apps/desktop/portable` so the full decode + classification pipeline runs on
//!   Linux without AppKit/Vision; on macOS, callers supply Apple Vision (`VNDetectBarcodesRequest`)
//!   strictly as a fallback for validated PNG/JPEG inputs when `rqrr` finds no QR code.

use std::{
    cell::Cell,
    fmt,
    fs::OpenOptions,
    io::{self, BufRead, Read, Seek, SeekFrom},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use hermes_core::{P2pPairingInput, P2pPairingInputError, parse_p2p_pairing_input_at};
use image::{
    DynamicImage, GenericImage, GenericImageView, GrayImage, ImageDecoder, ImageError, ImageFormat,
    ImageReader, Limits, Luma, imageops::FilterType,
};
use zeroize::Zeroizing;

/// Maximum raw image input size in bytes (16 MiB, D9).
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum accepted image width or height in pixels (8192, D9).
pub const MAX_IMAGE_DIMENSION: u32 = 8_192;
/// Maximum accepted total pixel count for cooperatively cancellable formats such as PNG
/// (`8192 × 8192`, D9).
pub const MAX_IMAGE_PIXELS: u64 = (MAX_IMAGE_DIMENSION as u64) * (MAX_IMAGE_DIMENSION as u64);
/// Maximum accepted total pixel count for non-cooperative image decoding (JPEG, and macOS
/// clipboard TIFF-only pre-conversion bounds).
///
/// 24 MP covers 5K (`5120×2880`) and 6K (`6016×3384`) Retina screenshots plus 12–24 MP phone
/// photos while keeping worst-case non-cooperative decode time and peak RAM tightly bounded.
pub const MAX_NON_COOPERATIVE_IMAGE_PIXELS: u64 = 24_000_000;
/// Default per-image QR decoding wall-clock time budget (D9).
pub const DEFAULT_DECODE_BUDGET: Duration = Duration::from_secs(3);

/// Cap total decoded pixel buffer allocations (`256 MiB` = `8192×8192` RGBA8).
const MAX_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;
/// Cap `png::Decoder` internal allocations (metadata chunks + scanline scratch buffers).
/// Ancillary text and ICC chunks (`iCCP`, `tEXt`, `zTXt`, `iTXt`) are skipped entirely for QR
/// decoding, and this limit additionally prevents any remaining chunk from allocating unboundedly.
const MAX_PNG_INTERNAL_LIMIT_BYTES: usize = 8 * 1024 * 1024;
/// Maximum UTF-8 clipboard text size copied natively when an image is also present on the
/// macOS pasteboard (plenty for any Hermes invite link/code or gateway name).
pub const MAX_CLIPBOARD_TEXT_BYTES: usize = 256 * 1024;
/// Long-edge cap before the first `rqrr` pass so huge screenshots/images bound CPU & RAM.
/// Only images already `<= PRIMARY_SCAN_MAX_DIM` are scanned at full resolution.
const PRIMARY_SCAN_MAX_DIM: u32 = 2_048;
/// Above this dimension (up to `PRIMARY_SCAN_MAX_DIM`), if the primary pass finds nothing and time
/// remains, try one smaller downscaled pass to handle moire / heavy pixel noise.
const DOWNSCALE_FALLBACK_THRESHOLD: u32 = 1_600;
/// Maximum edge length for the secondary downscaled `rqrr` pass.
const DOWNSCALE_FALLBACK_MAX_DIM: u32 = 1_200;
/// Chunk size for bounded, cancellable file reads.
const FILE_READ_CHUNK_BYTES: usize = 64 * 1024;
/// Chunk size exposed per `Read` / `BufRead::fill_buf` step to image codecs so synchronous
/// decoders (`png`, `jpeg`) observe deadlines and cancellation promptly mid-decode (Codex 2).
const CODEC_READ_CHUNK_BYTES: usize = 4 * 1024;
/// Poll granularity while waiting on the decode worker so external cancellation aborts promptly
/// even when the wall-clock budget still has seconds remaining.
const WORKER_POLL_SLICE: Duration = Duration::from_millis(15);
/// Maximum number of concurrent decode worker threads (guards against pathological thread pileups).
const MAX_CONCURRENT_DECODE_WORKERS: usize = 8;

struct WorkerSlot {
    id: u64,
    draining: bool,
    cancel: Arc<AtomicBool>,
}

impl WorkerSlot {
    fn is_draining(&self) -> bool {
        self.draining || self.cancel.load(Ordering::Acquire)
    }
}

struct WorkerPoolState {
    next_id: u64,
    started_count: u64,
    slots: Vec<WorkerSlot>,
}

impl WorkerPoolState {
    fn new() -> Self {
        Self {
            next_id: 1,
            started_count: 0,
            slots: Vec::new(),
        }
    }

    fn has_draining_other_than(&self, ignored_cancel: Option<&Arc<AtomicBool>>) -> bool {
        self.slots.iter().any(|slot| {
            let is_ignored = ignored_cancel.is_some_and(|c| Arc::ptr_eq(&slot.cancel, c));
            !is_ignored && slot.is_draining()
        })
    }
}

fn worker_pool() -> &'static (Mutex<WorkerPoolState>, Condvar) {
    static POOL: OnceLock<(Mutex<WorkerPoolState>, Condvar)> = OnceLock::new();
    POOL.get_or_init(|| (Mutex::new(WorkerPoolState::new()), Condvar::new()))
}

/// Number of QR decode worker threads currently executing (used by tests to verify bounded
/// workers actually terminate promptly after a deadline/cancellation instead of leaking).
pub fn active_decode_workers() -> usize {
    let (lock, _) = worker_pool();
    lock.lock().unwrap_or_else(PoisonError::into_inner).slots.len()
}

/// Total number of QR decode worker threads started in this process (used by tests to prove
/// pre-decode rejections never spawn a worker thread).
pub fn decode_workers_started() -> u64 {
    let (lock, _) = worker_pool();
    lock.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .started_count
}

/// True while any worker from a timed-out or cancelled QR image import is still draining.
///
/// UI import admission checks this so repeated imports immediately display
/// [`QrImageError::PreviousDecodeStillFinishing`] instead of piling up additional workers.
pub fn has_draining_decode_worker() -> bool {
    has_draining_decode_worker_excluding(None)
}

/// True while any worker OTHER than `replaced_cancel` (the same form's own just-cancelled active
/// import) is still draining.
///
/// User-initiated replacement cancels the active import first and passes its cancel token here so
/// a form never blocks its own replacement with [`QrImageError::PreviousDecodeStillFinishing`],
/// while still rejecting if any other draining worker has not exited yet.
pub fn has_draining_decode_worker_excluding(replaced_cancel: Option<&Arc<AtomicBool>>) -> bool {
    let (lock, _) = worker_pool();
    lock.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .has_draining_other_than(replaced_cancel)
}

fn mark_slot_draining(slot_id: u64) {
    let (lock, cvar) = worker_pool();
    let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(slot) = state.slots.iter_mut().find(|s| s.id == slot_id) {
        slot.draining = true;
        cvar.notify_all();
    }
}

/// Successful QR image classification: either a single unambiguous Hermes invite or multiple
/// distinct invites that the user must explicitly choose between.
#[derive(Clone)]
pub enum QrDecodeResult {
    Single(P2pPairingInput),
    Multiple(Vec<P2pPairingInput>),
}

impl fmt::Debug for QrDecodeResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Single(input) => f.debug_tuple("Single").field(input).finish(),
            Self::Multiple(inputs) => f.debug_tuple("Multiple").field(inputs).finish(),
        }
    }
}

/// Errors produced when decoding or classifying QR codes from an image.
///
/// Every message is fixed/sanitized and never echoes raw QR contents, URLs, or file data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrImageError {
    FileTooLarge,
    DimensionsTooLarge,
    MetadataTooLarge,
    TimedOut,
    PreviousDecodeStillFinishing,
    NotAFile,
    ReadFailed,
    UnsupportedFormat,
    DecodeFailed,
    NoQrFound,
    NotHermes,
    InvalidInvite(P2pPairingInputError),
}

impl QrImageError {
    pub fn message(&self) -> String {
        match self {
            Self::FileTooLarge => "Image is too large (maximum 16 MiB).".to_owned(),
            Self::DimensionsTooLarge => {
                "Image is too large (maximum 8192 × 8192 pixels, or 24 MP for JPEG).".to_owned()
            }
            Self::MetadataTooLarge => {
                "Image metadata is too large (maximum 8 MiB). Try re-saving or cropping the \
                 screenshot."
                    .to_owned()
            }
            Self::TimedOut => {
                "Timed out scanning the image for a QR code. Try cropping closer to the QR code."
                    .to_owned()
            }
            Self::PreviousDecodeStillFinishing => {
                "Still finishing the previous image. Please wait a moment and try again.".to_owned()
            }
            Self::NotAFile => "Only image files can be scanned for a QR code.".to_owned(),
            Self::ReadFailed => "Could not read the selected image file.".to_owned(),
            Self::UnsupportedFormat => "Use a PNG or JPEG screenshot.".to_owned(),
            Self::DecodeFailed => {
                "Could not open this image. Use a PNG or JPEG screenshot.".to_owned()
            }
            Self::NoQrFound => "No QR code found in this image.".to_owned(),
            Self::NotHermes => "This QR code isn’t a Hermes invite.".to_owned(),
            Self::InvalidInvite(err) => err.message().to_owned(),
        }
    }
}

impl fmt::Display for QrImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for QrImageError {}

/// Supported QR image container formats, sniffed strictly from magic bytes (never file extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllowedQrImageFormat {
    Png,
    Jpeg,
}

impl AllowedQrImageFormat {
    pub const fn to_image_format(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::Jpeg => ImageFormat::Jpeg,
        }
    }

    pub const fn max_pixels(self) -> u64 {
        match self {
            Self::Png => MAX_IMAGE_PIXELS,
            Self::Jpeg => MAX_NON_COOPERATIVE_IMAGE_PIXELS,
        }
    }
}

/// Sniff whether `bytes` starts with PNG (`\x89PNG\r\n\x1a\n`) or JPEG (`\xFF\xD8\xFF`) magic
/// bytes. Never inspects file extensions and never invokes decoders for disallowed containers
/// (WebP, GIF, TIFF, BMP, HEIC, etc.).
pub fn sniff_allowed_qr_image_format(bytes: &[u8]) -> Option<AllowedQrImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(AllowedQrImageFormat::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(AllowedQrImageFormat::Jpeg)
    } else {
        None
    }
}

/// Sniff whether `bytes` starts with standard little-endian (`II*\0`) or big-endian (`MM\0*`)
/// TIFF magic bytes (used strictly for macOS clipboard TIFF-only fallback conversion).
pub fn is_tiff_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"II*\x00") || bytes.starts_with(b"MM\x00*")
}

/// Declared representation kind offered by a clipboard / pasteboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardImageKind {
    Png,
    Jpeg,
    Tiff,
    OtherUnsupported,
}

/// Payload attached to a clipboard image representation candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardImageBytes<'a> {
    Bytes(&'a [u8]),
    TooLarge,
}

/// Result of selecting the preferred image representation from a clipboard / pasteboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardImagePick {
    /// No image representations were present on the clipboard.
    None,
    /// A magic-verified PNG or JPEG representation was selected (PNG preferred over JPEG).
    Allowed {
        format: AllowedQrImageFormat,
        bytes: Vec<u8>,
    },
    /// Only magic-verified TIFF representation(s) were available (no PNG/JPEG or disallowed
    /// format present). On macOS, callers may convert this to PNG after checking TIFF pixel caps.
    TiffOnly(Vec<u8>),
    /// An offered eligible representation exceeded [`MAX_IMAGE_BYTES`].
    TooLarge,
    /// Only disallowed or unrecognized image representations were available.
    Unsupported,
}

/// Select the preferred QR image representation when a clipboard offers one or more formats:
/// 1. Prefer PNG (verified from magic bytes, never trusting clipboard type metadata alone).
/// 2. Then JPEG (verified from magic bytes).
/// 3. If neither PNG nor JPEG is offered and ONLY TIFF is present (verified from TIFF magic
///    bytes, with no disallowed non-TIFF format present), return [`ClipboardImagePick::TiffOnly`].
/// 4. Otherwise return [`ClipboardImagePick::TooLarge`] or [`ClipboardImagePick::Unsupported`].
pub fn select_clipboard_image<'a>(
    candidates: &[(ClipboardImageKind, ClipboardImageBytes<'a>)],
) -> ClipboardImagePick {
    if candidates.is_empty() {
        return ClipboardImagePick::None;
    }

    let mut best_jpeg: Option<&'a [u8]> = None;
    let mut best_tiff: Option<&'a [u8]> = None;
    let mut saw_allowed_too_large = false;
    let mut saw_tiff_too_large = false;
    let mut saw_disallowed = false;

    for &(kind, payload) in candidates {
        match payload {
            ClipboardImageBytes::TooLarge => match kind {
                ClipboardImageKind::Png | ClipboardImageKind::Jpeg => {
                    saw_allowed_too_large = true;
                }
                ClipboardImageKind::Tiff => {
                    saw_tiff_too_large = true;
                }
                ClipboardImageKind::OtherUnsupported => {
                    saw_disallowed = true;
                }
            },
            ClipboardImageBytes::Bytes(bytes) => {
                if bytes.len() > MAX_IMAGE_BYTES {
                    match sniff_allowed_qr_image_format(bytes) {
                        Some(AllowedQrImageFormat::Png | AllowedQrImageFormat::Jpeg) => {
                            saw_allowed_too_large = true;
                        }
                        None if is_tiff_magic(bytes) => {
                            saw_tiff_too_large = true;
                        }
                        None => {
                            saw_disallowed = true;
                        }
                    }
                    continue;
                }
                match sniff_allowed_qr_image_format(bytes) {
                    Some(AllowedQrImageFormat::Png) => {
                        return ClipboardImagePick::Allowed {
                            format: AllowedQrImageFormat::Png,
                            bytes: bytes.to_vec(),
                        };
                    }
                    Some(AllowedQrImageFormat::Jpeg) => {
                        if best_jpeg.is_none() {
                            best_jpeg = Some(bytes);
                        }
                    }
                    None if is_tiff_magic(bytes) => {
                        if best_tiff.is_none() {
                            best_tiff = Some(bytes);
                        }
                    }
                    None => {
                        saw_disallowed = true;
                    }
                }
            }
        }
    }

    if let Some(jpeg) = best_jpeg {
        return ClipboardImagePick::Allowed {
            format: AllowedQrImageFormat::Jpeg,
            bytes: jpeg.to_vec(),
        };
    }
    if saw_allowed_too_large {
        return ClipboardImagePick::TooLarge;
    }
    if !saw_disallowed {
        if let Some(tiff) = best_tiff {
            return ClipboardImagePick::TiffOnly(tiff.to_vec());
        }
        if saw_tiff_too_large {
            return ClipboardImagePick::TooLarge;
        }
    }
    ClipboardImagePick::Unsupported
}

/// macOS pasteboard image UTIs that are disallowed for QR import (rejected from available type
/// metadata without reading or copying their bytes).
pub const DISALLOWED_CLIPBOARD_IMAGE_UTIS: &[&str] = &[
    "org.webmproject.webp",
    "com.compuserve.gif",
    "com.microsoft.bmp",
    "public.heic",
    "public.heif",
    "public.svg-image",
    "com.microsoft.ico",
    "public.pbm",
    "public.jpeg-2000",
    "public.avif",
    "com.adobe.photoshop-image",
];

/// Result of reading UTF-8 plain text from the pasteboard with a strict byte cap.
///
/// `Debug` redacts text contents so invite bearer secrets never appear in logs or test output.
#[derive(Clone, PartialEq, Eq)]
pub enum BoundedPasteboardText {
    /// No string representation is present on the pasteboard.
    None,
    /// A string representation within the byte cap was read.
    Text(String),
    /// A string representation exceeded the byte cap and was rejected before copying.
    TooLarge,
}

impl fmt::Debug for BoundedPasteboardText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Text(text) => write!(f, "Text(<redacted; {} bytes>)", text.len()),
            Self::TooLarge => f.write_str("TooLarge"),
        }
    }
}

/// Result of one native pasteboard read sequence for the P2P add-gateway form.
///
/// Decides Finder files vs valid-Hermes text vs bounded image vs fallback text from one read
/// sequence without ever invoking GPUI's unbounded `read_from_clipboard()` on macOS (Codex P2).
/// `Debug` redacts text contents so invite bearer secrets are never echoed.
#[derive(Clone, PartialEq, Eq)]
pub enum P2pPasteboardPayload {
    /// Pasteboard held no usable file paths, image, or text.
    Empty,
    /// Finder-copied file path(s) (`NSFilenamesPboardType`).
    Files(Vec<PathBuf>),
    /// Bounded non-empty trimmed UTF-8 text (a valid Hermes invite, or non-Hermes text when no
    /// image representation is present).
    Text(String),
    /// Plain text exceeded [`MAX_CLIPBOARD_TEXT_BYTES`] and no image representation was present.
    TextTooLarge,
    /// Image representation selected from the pasteboard (`Allowed`, `TiffOnly`, `TooLarge`, or
    /// `Unsupported`).
    Image(ClipboardImagePick),
}

impl fmt::Debug for P2pPasteboardPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("Empty"),
            Self::Files(paths) => f.debug_tuple("Files").field(&paths.len()).finish(),
            Self::Text(text) => write!(f, "Text(<redacted; {} bytes>)", text.len()),
            Self::TextTooLarge => f.write_str("TextTooLarge"),
            Self::Image(pick) => f.debug_tuple("Image").field(pick).finish(),
        }
    }
}

/// Lazy, size-checked pasteboard reader shared between the macOS `NSPasteboard` adapter
/// (`pasteboard.rs`) and portable tests.
///
/// Text is read strictly through string-only queries (`stringForType:NSPasteboardTypeString` on
/// macOS) with a byte cap so text paste never fetches image data. Image candidates check
/// `byte_len` against [`MAX_IMAGE_BYTES`] and inspect leading magic bytes via `read_header` BEFORE
/// calling `copy_bytes`, guaranteeing oversized or mislabelled items never allocate or copy into a
/// `Vec<u8>`.
pub trait BoundedPasteboardSource {
    fn has_type(&self, uti: &str) -> bool;
    fn read_filenames(&self) -> Vec<PathBuf>;
    fn read_text_bounded(&self, max_bytes: usize) -> BoundedPasteboardText;
    fn byte_len(&self, uti: &str) -> Option<usize>;
    fn read_header(&self, uti: &str, buf: &mut [u8; 8]) -> usize;
    fn copy_bytes(&self, uti: &str) -> Option<Vec<u8>>;
}

/// Decide Finder files vs valid-Hermes text vs bounded image vs fallback text from ONE pasteboard
/// read sequence (Codex P2).
///
/// Order:
/// 1. Finder-copied file path(s) (`NSFilenamesPboardType`), without touching text or image bytes.
/// 2. Bounded UTF-8 plain text (`stringForType:NSPasteboardTypeString` on macOS). When the trimmed
///    text is a valid Hermes invite code or pairing link, return `Text` immediately with zero
///    image reads.
/// 3. Bounded image selection (`read_bounded_pasteboard_image`: PNG -> JPEG -> disallow check ->
///    TIFF-only, verifying `byte_len <= MAX_IMAGE_BYTES` and 8-byte magic before copying).
/// 4. When no image is present, return any non-empty trimmed text (`Text`), `TextTooLarge`, or
///    `Empty`.
pub fn read_p2p_pasteboard_from_source(
    source: &impl BoundedPasteboardSource,
    max_text_bytes: usize,
    now_unix_secs: u64,
) -> P2pPasteboardPayload {
    let paths = source.read_filenames();
    if !paths.is_empty() {
        return P2pPasteboardPayload::Files(paths);
    }

    let text_state = match source.read_text_bounded(max_text_bytes) {
        BoundedPasteboardText::Text(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                BoundedPasteboardText::None
            } else {
                let trimmed_owned = trimmed.to_owned();
                if parse_p2p_pairing_input_at(trimmed_owned.clone(), now_unix_secs).is_ok() {
                    return P2pPasteboardPayload::Text(trimmed_owned);
                }
                BoundedPasteboardText::Text(trimmed_owned)
            }
        }
        other => other,
    };

    match read_bounded_pasteboard_image(source) {
        ClipboardImagePick::None => match text_state {
            BoundedPasteboardText::Text(text) => P2pPasteboardPayload::Text(text),
            BoundedPasteboardText::TooLarge => P2pPasteboardPayload::TextTooLarge,
            BoundedPasteboardText::None => P2pPasteboardPayload::Empty,
        },
        pick => P2pPasteboardPayload::Image(pick),
    }
}

/// Inspect a pasteboard via [`BoundedPasteboardSource`] with strict pre-copy bounds:
/// 1. Skip Finder file copies (`NSFilenamesPboardType`), handled as file imports.
/// 2. Prefer PNG (`public.png`), then JPEG (`public.jpeg`), checking `byte_len <= MAX_IMAGE_BYTES`
///    and magic bytes BEFORE copying into a `Vec<u8>`.
/// 3. Reject immediately if any disallowed raster/image UTI is offered without PNG/JPEG (without
///    fetching its bytes).
/// 4. If only TIFF (`public.tiff`) is available, check `byte_len <= MAX_IMAGE_BYTES` and TIFF
///    magic BEFORE copying into a `Vec<u8>`, returning `TiffOnly`.
pub fn read_bounded_pasteboard_image(source: &impl BoundedPasteboardSource) -> ClipboardImagePick {
    if source.has_type("NSFilenamesPboardType") {
        return ClipboardImagePick::None;
    }

    let mut saw_allowed_too_large = false;
    let mut saw_invalid_image = false;

    for (uti, expected) in [
        ("public.png", AllowedQrImageFormat::Png),
        ("public.jpeg", AllowedQrImageFormat::Jpeg),
    ] {
        if !source.has_type(uti) {
            continue;
        }
        let Some(len) = source.byte_len(uti) else {
            continue;
        };
        if len > MAX_IMAGE_BYTES {
            saw_allowed_too_large = true;
            continue;
        }
        let mut header = [0u8; 8];
        let header_len = source.read_header(uti, &mut header);
        if sniff_allowed_qr_image_format(&header[..header_len]) != Some(expected) {
            saw_invalid_image = true;
            continue;
        }
        let Some(bytes) = source.copy_bytes(uti) else {
            continue;
        };
        if bytes.len() > MAX_IMAGE_BYTES {
            saw_allowed_too_large = true;
            continue;
        }
        if sniff_allowed_qr_image_format(&bytes) == Some(expected) {
            return ClipboardImagePick::Allowed {
                format: expected,
                bytes,
            };
        }
        saw_invalid_image = true;
    }

    if saw_allowed_too_large {
        return ClipboardImagePick::TooLarge;
    }

    if DISALLOWED_CLIPBOARD_IMAGE_UTIS
        .iter()
        .any(|uti| source.has_type(uti))
    {
        return ClipboardImagePick::Unsupported;
    }

    if !saw_invalid_image && source.has_type("public.tiff") {
        if let Some(len) = source.byte_len("public.tiff") {
            if len > MAX_IMAGE_BYTES {
                return ClipboardImagePick::TooLarge;
            }
            let mut header = [0u8; 8];
            let header_len = source.read_header("public.tiff", &mut header);
            if !is_tiff_magic(&header[..header_len]) {
                return ClipboardImagePick::Unsupported;
            }
            if let Some(bytes) = source.copy_bytes("public.tiff") {
                if bytes.len() > MAX_IMAGE_BYTES {
                    return ClipboardImagePick::TooLarge;
                }
                if is_tiff_magic(&bytes) {
                    return ClipboardImagePick::TiffOnly(bytes);
                }
                return ClipboardImagePick::Unsupported;
            }
        }
    }

    if saw_invalid_image {
        ClipboardImagePick::Unsupported
    } else {
        ClipboardImagePick::None
    }
}

/// Outcome of an optional platform fallback decoder (macOS Vision `VNDetectBarcodesRequest`).
#[derive(Debug)]
pub enum FallbackError {
    DimensionsTooLarge,
    UnsupportedFormat,
    TimedOut,
    Unavailable,
}

struct WorkerSlotGuard {
    id: u64,
}

impl WorkerSlotGuard {
    fn acquire(
        started: Instant,
        budget: Duration,
        cancel: &Arc<AtomicBool>,
        replaced_cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<Self, QrImageError> {
        let (lock, cvar) = worker_pool();
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if state.has_draining_other_than(replaced_cancel) {
                return Err(QrImageError::PreviousDecodeStillFinishing);
            }
            if state.slots.len() < MAX_CONCURRENT_DECODE_WORKERS {
                let id = state.next_id;
                state.next_id = state.next_id.wrapping_add(1).max(1);
                state.started_count = state.started_count.saturating_add(1);
                state.slots.push(WorkerSlot {
                    id,
                    draining: false,
                    cancel: cancel.clone(),
                });
                return Ok(Self { id });
            }
            if is_stopped(started, budget, cancel) {
                return Err(QrImageError::TimedOut);
            }
            let remaining = budget.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(QrImageError::TimedOut);
            }
            let wait = remaining.min(Duration::from_millis(25));
            let (guard, _) = cvar
                .wait_timeout(state, wait)
                .unwrap_or_else(PoisonError::into_inner);
            state = guard;
        }
    }
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        let (lock, cvar) = worker_pool();
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        state.slots.retain(|s| s.id != self.id);
        cvar.notify_all();
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn is_stopped(started: Instant, budget: Duration, cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Acquire) || started.elapsed() > budget
}

fn check_budget(
    started: Instant,
    budget: Duration,
    cancel: &AtomicBool,
) -> Result<(), QrImageError> {
    if is_stopped(started, budget, cancel) {
        Err(QrImageError::TimedOut)
    } else {
        Ok(())
    }
}

/// Decode QR code(s) from an in-memory image buffer using the portable `rqrr` decoder.
pub fn decode_qr_image_bytes(bytes: &[u8]) -> Result<QrDecodeResult, QrImageError> {
    decode_qr_image_bytes_with_options(bytes, DEFAULT_DECODE_BUDGET, unix_now_secs())
}

/// Deterministic-clock and custom-budget variant of [`decode_qr_image_bytes`] for tests.
pub fn decode_qr_image_bytes_with_options(
    bytes: &[u8],
    budget: Duration,
    now_unix_secs: u64,
) -> Result<QrDecodeResult, QrImageError> {
    decode_qr_image_bytes_with_fallback(
        bytes,
        budget,
        now_unix_secs,
        None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
    )
}

/// Decode QR code(s) from an in-memory PNG or JPEG buffer, optionally invoking a platform fallback
/// (Apple Vision `VNDetectBarcodesRequest` on macOS) strictly when `rqrr` finds no QR code in a
/// validated PNG or JPEG image.
pub fn decode_qr_image_bytes_with_fallback<F>(
    bytes: &[u8],
    budget: Duration,
    now_unix_secs: u64,
    fallback: Option<F>,
) -> Result<QrDecodeResult, QrImageError>
where
    F: FnOnce(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError> + Send + 'static,
{
    let cancel = Arc::new(AtomicBool::new(false));
    decode_qr_image_bytes_cancellable(bytes, budget, now_unix_secs, cancel, fallback)
}

/// Cancellable variant of [`decode_qr_image_bytes_with_fallback`] so UI callers can abort
/// outstanding decodes when the pairing form closes or times out.
///
/// Format allowlist sniffing (PNG/JPEG magic bytes) and header-only bounds checks run before
/// copying bytes or starting a decode worker. The decode pipeline — codec decode, grayscale
/// conversion, downscaling, `rqrr` passes, and any PNG/JPEG platform fallback (Apple Vision) —
/// executes inside one bounded worker slot under the shared deadline and cancellation flag.
pub fn decode_qr_image_bytes_cancellable<F>(
    bytes: &[u8],
    budget: Duration,
    now_unix_secs: u64,
    cancel: Arc<AtomicBool>,
    fallback: Option<F>,
) -> Result<QrDecodeResult, QrImageError>
where
    F: FnOnce(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError> + Send + 'static,
{
    decode_qr_image_bytes_replacing(bytes, budget, now_unix_secs, cancel, None, fallback)
}

/// Replacement-aware variant of [`decode_qr_image_bytes_cancellable`].
///
/// When `replaced_cancel` is `Some`, the worker slot carrying that exact cancellation token (the
/// same form's own just-cancelled active import) is excluded from the draining-worker gate so a
/// user-initiated replace never rejects itself with `PreviousDecodeStillFinishing`. Any other
/// draining worker still trips the gate.
pub fn decode_qr_image_bytes_replacing<F>(
    bytes: &[u8],
    budget: Duration,
    now_unix_secs: u64,
    cancel: Arc<AtomicBool>,
    replaced_cancel: Option<Arc<AtomicBool>>,
    fallback: Option<F>,
) -> Result<QrDecodeResult, QrImageError>
where
    F: FnOnce(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError> + Send + 'static,
{
    let started = Instant::now();
    if budget.is_zero() || cancel.load(Ordering::Acquire) {
        return Err(QrImageError::TimedOut);
    }
    if has_draining_decode_worker_excluding(replaced_cancel.as_ref()) {
        return Err(QrImageError::PreviousDecodeStillFinishing);
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(QrImageError::FileTooLarge);
    }
    let format = sniff_allowed_qr_image_format(bytes).ok_or(QrImageError::UnsupportedFormat)?;
    precheck_header_bounds(bytes, format)?;

    let owned_bytes = bytes.to_vec();
    run_bounded_worker(
        started,
        budget,
        cancel,
        replaced_cancel.as_ref(),
        move |worker_cancel, partial| {
            run_full_pipeline_on_bytes(
                &owned_bytes,
                started,
                budget,
                now_unix_secs,
                &worker_cancel,
                &partial,
                fallback,
            )
        },
        now_unix_secs,
    )
}

/// Decode QR code(s) from a macOS clipboard-only TIFF payload by running a bounded system
/// TIFF → PNG converter inside the same worker pool, wall-clock budget, cancellation flag, and
/// draining-worker gate as normal PNG/JPEG imports.
///
/// Rejects `> 16 MiB` payloads (`FileTooLarge`) and non-TIFF magic bytes (`UnsupportedFormat`)
/// immediately before starting any worker. The converter's output MUST be valid PNG bytes
/// (`<= 16 MiB`, PNG magic) and flows through the standard PNG decode + Vision pipeline.
pub fn decode_qr_clipboard_tiff_cancellable<C, F>(
    tiff_bytes: &[u8],
    budget: Duration,
    now_unix_secs: u64,
    cancel: Arc<AtomicBool>,
    convert_tiff_to_png: C,
    fallback: Option<F>,
) -> Result<QrDecodeResult, QrImageError>
where
    C: FnOnce(&[u8], Duration, &AtomicBool) -> Result<Vec<u8>, QrImageError> + Send + 'static,
    F: FnOnce(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError> + Send + 'static,
{
    decode_qr_clipboard_tiff_replacing(
        tiff_bytes,
        budget,
        now_unix_secs,
        cancel,
        None,
        convert_tiff_to_png,
        fallback,
    )
}

/// Replacement-aware variant of [`decode_qr_clipboard_tiff_cancellable`].
pub fn decode_qr_clipboard_tiff_replacing<C, F>(
    tiff_bytes: &[u8],
    budget: Duration,
    now_unix_secs: u64,
    cancel: Arc<AtomicBool>,
    replaced_cancel: Option<Arc<AtomicBool>>,
    convert_tiff_to_png: C,
    fallback: Option<F>,
) -> Result<QrDecodeResult, QrImageError>
where
    C: FnOnce(&[u8], Duration, &AtomicBool) -> Result<Vec<u8>, QrImageError> + Send + 'static,
    F: FnOnce(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError> + Send + 'static,
{
    let started = Instant::now();
    if budget.is_zero() || cancel.load(Ordering::Acquire) {
        return Err(QrImageError::TimedOut);
    }
    if has_draining_decode_worker_excluding(replaced_cancel.as_ref()) {
        return Err(QrImageError::PreviousDecodeStillFinishing);
    }
    if tiff_bytes.len() > MAX_IMAGE_BYTES {
        return Err(QrImageError::FileTooLarge);
    }
    if !is_tiff_magic(tiff_bytes) {
        return Err(QrImageError::UnsupportedFormat);
    }

    let owned_tiff = tiff_bytes.to_vec();
    run_bounded_worker(
        started,
        budget,
        cancel,
        replaced_cancel.as_ref(),
        move |worker_cancel, partial| {
            check_budget(started, budget, &worker_cancel)?;
            let remaining = budget.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(QrImageError::TimedOut);
            }
            let png_bytes = convert_tiff_to_png(&owned_tiff, remaining, &worker_cancel)?;
            check_budget(started, budget, &worker_cancel)?;
            if png_bytes.len() > MAX_IMAGE_BYTES {
                return Err(QrImageError::FileTooLarge);
            }
            if sniff_allowed_qr_image_format(&png_bytes) != Some(AllowedQrImageFormat::Png) {
                return Err(QrImageError::UnsupportedFormat);
            }
            run_full_pipeline_on_bytes(
                &png_bytes,
                started,
                budget,
                now_unix_secs,
                &worker_cancel,
                &partial,
                fallback,
            )
        },
        now_unix_secs,
    )
}

/// Read an image file into memory (strictly bounded to `<= 16 MiB` and regular files only) and
/// decode QR code(s) with the portable `rqrr` decoder.
pub fn decode_qr_image_file(path: &Path) -> Result<QrDecodeResult, QrImageError> {
    decode_qr_image_file_with_options(path, DEFAULT_DECODE_BUDGET, unix_now_secs())
}

/// Deterministic-clock and custom-budget variant of [`decode_qr_image_file`].
pub fn decode_qr_image_file_with_options(
    path: &Path,
    budget: Duration,
    now_unix_secs: u64,
) -> Result<QrDecodeResult, QrImageError> {
    decode_qr_image_file_with_fallback(
        path,
        budget,
        now_unix_secs,
        None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
    )
}

/// Read an image file into memory (strictly bounded to `<= 16 MiB` and regular files only) and
/// decode QR code(s), optionally invoking a platform fallback when `rqrr` finds nothing.
pub fn decode_qr_image_file_with_fallback<F>(
    path: &Path,
    budget: Duration,
    now_unix_secs: u64,
    fallback: Option<F>,
) -> Result<QrDecodeResult, QrImageError>
where
    F: FnOnce(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError> + Send + 'static,
{
    let cancel = Arc::new(AtomicBool::new(false));
    decode_qr_image_file_cancellable(path, budget, now_unix_secs, cancel, fallback)
}

/// Cancellable variant of [`decode_qr_image_file_with_fallback`] running file metadata validation,
/// non-blocking open, bounded read, codec decode, `rqrr`, and any platform fallback inside a
/// single wall-clock budgeted worker slot (Codex 2).
pub fn decode_qr_image_file_cancellable<F>(
    path: &Path,
    budget: Duration,
    now_unix_secs: u64,
    cancel: Arc<AtomicBool>,
    fallback: Option<F>,
) -> Result<QrDecodeResult, QrImageError>
where
    F: FnOnce(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError> + Send + 'static,
{
    decode_qr_image_file_replacing(path, budget, now_unix_secs, cancel, None, fallback)
}

/// Replacement-aware variant of [`decode_qr_image_file_cancellable`].
pub fn decode_qr_image_file_replacing<F>(
    path: &Path,
    budget: Duration,
    now_unix_secs: u64,
    cancel: Arc<AtomicBool>,
    replaced_cancel: Option<Arc<AtomicBool>>,
    fallback: Option<F>,
) -> Result<QrDecodeResult, QrImageError>
where
    F: FnOnce(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError> + Send + 'static,
{
    let started = Instant::now();
    if budget.is_zero() || cancel.load(Ordering::Acquire) {
        return Err(QrImageError::TimedOut);
    }
    if has_draining_decode_worker_excluding(replaced_cancel.as_ref()) {
        return Err(QrImageError::PreviousDecodeStillFinishing);
    }

    let owned_path: PathBuf = path.to_path_buf();
    run_bounded_worker(
        started,
        budget,
        cancel,
        replaced_cancel.as_ref(),
        move |worker_cancel, partial| {
            let bytes = read_bounded_image_file(&owned_path, started, budget, &worker_cancel)?;
            run_full_pipeline_on_bytes(
                &bytes,
                started,
                budget,
                now_unix_secs,
                &worker_cancel,
                &partial,
                fallback,
            )
        },
        now_unix_secs,
    )
}

enum RqrrStageOutcome {
    Payloads(Vec<Zeroizing<String>>),
    NeedsFallback,
}

fn recover_pass_1_or_timeout(
    partial: &Mutex<Vec<Zeroizing<String>>>,
    now_unix_secs: u64,
) -> Result<QrDecodeResult, QrImageError> {
    let recovered = {
        let mut guard = partial.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *guard)
    };
    if !recovered.is_empty()
        && let Ok(valid) = classify_qr_payloads_ref(&recovered, now_unix_secs)
    {
        return Ok(valid);
    }
    Err(QrImageError::TimedOut)
}

fn run_bounded_worker<W>(
    started: Instant,
    budget: Duration,
    cancel: Arc<AtomicBool>,
    replaced_cancel: Option<&Arc<AtomicBool>>,
    work: W,
    now_unix_secs: u64,
) -> Result<QrDecodeResult, QrImageError>
where
    W: FnOnce(Arc<AtomicBool>, Arc<Mutex<Vec<Zeroizing<String>>>>) -> Result<QrDecodeResult, QrImageError>
        + Send
        + 'static,
{
    run_bounded_worker_with_handle(started, budget, cancel, replaced_cancel, work, now_unix_secs).0
}

fn run_bounded_worker_with_handle<W>(
    started: Instant,
    budget: Duration,
    cancel: Arc<AtomicBool>,
    replaced_cancel: Option<&Arc<AtomicBool>>,
    work: W,
    now_unix_secs: u64,
) -> (
    Result<QrDecodeResult, QrImageError>,
    Option<thread::JoinHandle<()>>,
)
where
    W: FnOnce(Arc<AtomicBool>, Arc<Mutex<Vec<Zeroizing<String>>>>) -> Result<QrDecodeResult, QrImageError>
        + Send
        + 'static,
{
    let slot = match WorkerSlotGuard::acquire(started, budget, &cancel, replaced_cancel) {
        Ok(slot) => slot,
        Err(err) => return (Err(err), None),
    };
    let slot_id = slot.id;
    let partial: Arc<Mutex<Vec<Zeroizing<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let worker_partial = partial.clone();
    let worker_cancel = cancel.clone();
    let (tx, rx) = mpsc::sync_channel::<Result<QrDecodeResult, QrImageError>>(1);

    let Ok(handle) = thread::Builder::new()
        .name("angelos-qr-decode".to_owned())
        .spawn(move || {
            let slot = slot;
            let result = match catch_unwind(AssertUnwindSafe(|| work(worker_cancel, worker_partial)))
            {
                Ok(res) => res,
                Err(_) => Err(QrImageError::DecodeFailed),
            };
            // Free the slot only after `work` has fully finished and dropped its pixel buffers,
            // right before delivering the completed result to the caller so normal returns observe
            // `active_decode_workers() == 0` immediately.
            drop(slot);
            let _ = tx.send(result);
        })
    else {
        return (Err(QrImageError::DecodeFailed), None);
    };

    loop {
        if cancel.load(Ordering::Acquire) {
            mark_slot_draining(slot_id);
            return (Err(QrImageError::TimedOut), Some(handle));
        }
        let remaining = budget.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            cancel.store(true, Ordering::Release);
            mark_slot_draining(slot_id);
            // Never discard a valid normal-pass QR hit if the inverted pass timed out (Agy 5).
            return (recover_pass_1_or_timeout(&partial, now_unix_secs), Some(handle));
        }
        let wait = remaining.min(WORKER_POLL_SLICE);
        match rx.recv_timeout(wait) {
            Ok(res) => return (res, Some(handle)),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return (Err(QrImageError::DecodeFailed), Some(handle)),
        }
    }
}

fn run_full_pipeline_on_bytes<F>(
    bytes: &[u8],
    started: Instant,
    budget: Duration,
    now_unix_secs: u64,
    cancel: &Arc<AtomicBool>,
    partial: &Mutex<Vec<Zeroizing<String>>>,
    fallback: Option<F>,
) -> Result<QrDecodeResult, QrImageError>
where
    F: FnOnce(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>,
{
    let rqrr_res = run_rqrr_pipeline_on_bytes(
        bytes,
        started,
        budget,
        cancel,
        partial,
        fallback.is_some(),
    );

    match rqrr_res {
        Ok(RqrrStageOutcome::Payloads(payloads)) => {
            let outcome = classify_qr_payloads_ref(&payloads, now_unix_secs);
            drop(payloads);
            match outcome {
                Err(QrImageError::NoQrFound) => {}
                other => return other,
            }
        }
        Ok(RqrrStageOutcome::NeedsFallback) => {}
        Err(err) => return Err(err),
    }

    if let Some(fallback_fn) = fallback {
        check_budget(started, budget, cancel)?;
        let remaining = budget.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(QrImageError::TimedOut);
        }
        // Vision fallback is strictly limited to already-validated PNG/JPEG inputs.
        if sniff_allowed_qr_image_format(bytes).is_none() {
            return Err(QrImageError::UnsupportedFormat);
        }
        match fallback_fn(bytes, remaining, cancel) {
            Ok(raw_payloads) => {
                // Wrap decoded payloads immediately in `Zeroizing<String>` so every early-return
                // or timeout path wipes secret material on drop.
                let payloads: Vec<Zeroizing<String>> =
                    raw_payloads.into_iter().map(Zeroizing::new).collect();
                if cancel.load(Ordering::Acquire) {
                    return Err(QrImageError::TimedOut);
                }
                let outcome = classify_qr_payloads_ref(&payloads, now_unix_secs);
                if outcome.is_ok() {
                    return outcome;
                }
                check_budget(started, budget, cancel)?;
                return outcome;
            }
            Err(FallbackError::DimensionsTooLarge) => {
                return Err(QrImageError::DimensionsTooLarge);
            }
            Err(FallbackError::UnsupportedFormat) => {
                return Err(QrImageError::UnsupportedFormat);
            }
            Err(FallbackError::TimedOut) => return Err(QrImageError::TimedOut),
            Err(FallbackError::Unavailable) => {
                if is_stopped(started, budget, cancel) {
                    return Err(QrImageError::TimedOut);
                }
                return Err(QrImageError::NoQrFound);
            }
        }
    }

    Err(QrImageError::NoQrFound)
}

fn read_bounded_image_file(
    path: &Path,
    started: Instant,
    budget: Duration,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, QrImageError> {
    check_budget(started, budget, cancel)?;

    // Check `is_file()` via metadata BEFORE opening so named pipes (FIFOs) / sockets / directories
    // are rejected immediately without ever blocking in `open()`.
    let pre_meta = std::fs::metadata(path).map_err(|_| QrImageError::ReadFailed)?;
    if !pre_meta.is_file() {
        return Err(QrImageError::NotAFile);
    }
    if pre_meta.len() > MAX_IMAGE_BYTES as u64 {
        return Err(QrImageError::FileTooLarge);
    }
    check_budget(started, budget, cancel)?;

    // Also open with `O_NONBLOCK` on Unix and re-validate the opened descriptor's metadata to
    // close the TOCTOU window if the path is swapped for a FIFO between `metadata` and `open`.
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(0x0004); // O_NONBLOCK on Darwin
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(0x0800); // O_NONBLOCK on Linux (x86_64 / aarch64)
    }

    let mut file = opts.open(path).map_err(|_| QrImageError::ReadFailed)?;
    let meta = file.metadata().map_err(|_| QrImageError::ReadFailed)?;
    if !meta.is_file() {
        return Err(QrImageError::NotAFile);
    }
    if meta.len() > MAX_IMAGE_BYTES as u64 {
        return Err(QrImageError::FileTooLarge);
    }

    let cap = (meta.len() as usize).min(MAX_IMAGE_BYTES);
    let mut bytes = Vec::with_capacity(cap);
    let mut chunk = [0u8; FILE_READ_CHUNK_BYTES];
    let mut format_checked = false;
    loop {
        check_budget(started, budget, cancel)?;
        let n = file.read(&mut chunk).map_err(|_| QrImageError::ReadFailed)?;
        if n == 0 {
            break;
        }
        if bytes.len().saturating_add(n) > MAX_IMAGE_BYTES {
            return Err(QrImageError::FileTooLarge);
        }
        bytes.extend_from_slice(&chunk[..n]);
        // Reject disallowed formats (WebP, GIF, TIFF, BMP, HEIC, etc.) as soon as the leading
        // magic bytes arrive so large unsupported files fail immediately without reading further.
        if !format_checked && bytes.len() >= 8 {
            if sniff_allowed_qr_image_format(&bytes).is_none() {
                return Err(QrImageError::UnsupportedFormat);
            }
            format_checked = true;
        }
    }
    if sniff_allowed_qr_image_format(&bytes).is_none() {
        return Err(QrImageError::UnsupportedFormat);
    }
    Ok(bytes)
}

fn run_rqrr_pipeline_on_bytes(
    bytes: &[u8],
    started: Instant,
    budget: Duration,
    cancel: &Arc<AtomicBool>,
    partial: &Mutex<Vec<Zeroizing<String>>>,
    has_fallback: bool,
) -> Result<RqrrStageOutcome, QrImageError> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(QrImageError::FileTooLarge);
    }
    let format = sniff_allowed_qr_image_format(bytes).ok_or(QrImageError::UnsupportedFormat)?;
    check_budget(started, budget, cancel)?;

    let gray = decode_bounded_to_gray(bytes, format, started, budget, cancel)?;
    check_budget(started, budget, cancel)?;

    // Downscale oversized images (`> 2048` on the long edge) BEFORE the first `rqrr` pass to bound
    // memory and detection work. Full resolution is scanned only when the image is already <= 2048.
    // Use `Nearest` first so sharp desktop screenshots keep binary module edges without gray halo
    // thickening that can trip `rqrr`'s adaptive threshold on mostly-white canvases; fall back to
    // `Triangle` downscale if nothing was found and budget remains (helps noisy/moiré photos).
    let longest = gray.width().max(gray.height());
    let scan_img = if longest > PRIMARY_SCAN_MAX_DIM {
        let (new_w, new_h) = fit_dimensions(gray.width(), gray.height(), PRIMARY_SCAN_MAX_DIM);
        check_budget(started, budget, cancel)?;
        let resized =
            resize_bounded(&gray, new_w, new_h, FilterType::Nearest, started, budget, cancel)?;
        drop(gray);
        resized
    } else {
        gray
    };

    let mut payloads = scan_gray_normal_and_inverted(&scan_img, started, budget, cancel, partial)?;

    if payloads.is_empty()
        && scan_img.width().max(scan_img.height()) > DOWNSCALE_FALLBACK_THRESHOLD
        && !is_stopped(started, budget, cancel)
    {
        let (new_w, new_h) =
            fit_dimensions(scan_img.width(), scan_img.height(), DOWNSCALE_FALLBACK_MAX_DIM);
        if new_w > 0 && new_h > 0 && (new_w < scan_img.width() || new_h < scan_img.height()) {
            let small = resize_bounded(
                &scan_img,
                new_w,
                new_h,
                FilterType::Triangle,
                started,
                budget,
                cancel,
            )?;
            check_budget(started, budget, cancel)?;
            payloads = scan_gray_normal_and_inverted(&small, started, budget, cancel, partial)?;
        }
    }
    drop(scan_img);

    if payloads.is_empty() && has_fallback {
        return Ok(RqrrStageOutcome::NeedsFallback);
    }
    Ok(RqrrStageOutcome::Payloads(payloads))
}

/// Classify raw decoded QR payloads using the single core parser (`parse_p2p_pairing_input_at`).
///
/// - Deduplicates identical Hermes invites by `(invite_id, server_key)`.
/// - Returns `QrDecodeResult::Single` for one distinct valid Hermes invite.
/// - Returns `QrDecodeResult::Multiple` when two or more distinct valid Hermes invites appear so
///   the caller prompts the user to select one instead of picking silently.
/// - Returns the first specific Hermes error (`UnsupportedLink`, `MalformedLink`, `TooLong`,
///   `Invite(...)`) if no valid invite was found and at least one Hermes-like QR was invalid.
/// - Returns `QrImageError::NotHermes` when QRs were decoded but none was a Hermes invite.
pub fn classify_qr_payloads(
    payloads: &[String],
    now_unix_secs: u64,
) -> Result<QrDecodeResult, QrImageError> {
    classify_qr_payloads_ref(payloads, now_unix_secs)
}

/// Zero-copy slice-generic variant of [`classify_qr_payloads`] accepting `&[Zeroizing<String>]`
/// or `&[String]`.
pub fn classify_qr_payloads_ref<S: AsRef<str>>(
    payloads: &[S],
    now_unix_secs: u64,
) -> Result<QrDecodeResult, QrImageError> {
    if payloads.is_empty() {
        return Err(QrImageError::NoQrFound);
    }

    let mut valid: Vec<P2pPairingInput> = Vec::new();
    let mut first_hermes_error: Option<P2pPairingInputError> = None;

    for raw in payloads {
        match parse_p2p_pairing_input_at(raw.as_ref().to_owned(), now_unix_secs) {
            Ok(parsed) => {
                let already_seen = valid.iter().any(|existing| {
                    existing.preview.invite_id == parsed.preview.invite_id
                        && existing.preview.server_key == parsed.preview.server_key
                });
                if !already_seen {
                    valid.push(parsed);
                }
            }
            Err(P2pPairingInputError::NotHermes { .. }) => {}
            Err(err) => {
                if first_hermes_error.is_none() {
                    first_hermes_error = Some(err);
                }
            }
        }
    }

    match valid.len() {
        0 => match first_hermes_error {
            Some(err) => Err(QrImageError::InvalidInvite(err)),
            None => Err(QrImageError::NotHermes),
        },
        1 => Ok(QrDecodeResult::Single(valid.into_iter().next().unwrap())),
        _ => Ok(QrDecodeResult::Multiple(valid)),
    }
}

/// Per-format pixel cap: PNG streams incrementally through `CancellableSliceReader` and aborts
/// promptly even at `8192×8192`; JPEG decodes pixels outside the reader and is capped at
/// [`MAX_NON_COOPERATIVE_IMAGE_PIXELS`] (24 MP).
pub const fn max_pixels_for_format(format: Option<ImageFormat>) -> u64 {
    match format {
        Some(ImageFormat::Png) => MAX_IMAGE_PIXELS,
        _ => MAX_NON_COOPERATIVE_IMAGE_PIXELS,
    }
}

fn check_dimensions_for_allowed_format(
    format: AllowedQrImageFormat,
    w: u32,
    h: u32,
) -> Result<(), QrImageError> {
    if w > MAX_IMAGE_DIMENSION
        || h > MAX_IMAGE_DIMENSION
        || u64::from(w).saturating_mul(u64::from(h)) > format.max_pixels()
    {
        return Err(QrImageError::DimensionsTooLarge);
    }
    Ok(())
}

/// Zero-allocation JPEG SOF header dimension reader so over-cap JPEGs are rejected before
/// copying the compressed input buffer or spawning a worker thread.
///
/// Returns `None` for non-JPEG or exotic streams (e.g. DNL height=0), deferring cleanly to
/// `ImageReader::into_decoder()`.
fn parse_jpeg_sof_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i < bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let marker = bytes[i];
        i += 1;
        match marker {
            0x00 => return None,
            // Standalone markers with no length field.
            0x01 | 0xD0..=0xD8 => continue,
            // Start of Scan / End of Image — headers have ended.
            0xD9 | 0xDA => return None,
            _ => {
                if i + 2 > bytes.len() {
                    return None;
                }
                let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
                if seg_len < 2 || i + seg_len > bytes.len() {
                    return None;
                }
                // SOF0..SOF15 markers (excluding DHT 0xC4, JPG 0xC8, DAC 0xCC).
                if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF)
                    && seg_len >= 7
                {
                    let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                    let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                    if w > 0 && h > 0 {
                        return Some((w, h));
                    }
                    return None;
                }
                i += seg_len;
            }
        }
    }
    None
}

/// Zero-allocation PNG IHDR header dimension reader so over-cap PNGs are rejected from fixed
/// header offsets without invoking any PNG decoder or decompressing ancillary chunks (`iCCP`,
/// `zTXt`, `iTXt`, etc.).
///
/// Layout per ISO/IEC 15948:
/// - `0..8`:   PNG signature (`\x89PNG\r\n\x1a\n`)
/// - `8..12`:  IHDR chunk length (big-endian `u32`, must be `13`)
/// - `12..16`: IHDR chunk type (`b"IHDR"`)
/// - `16..20`: image width (big-endian `u32`, `> 0`)
/// - `20..24`: image height (big-endian `u32`, `> 0`)
///
/// Returns `None` for truncated or malformed headers, deferring cleanly to the bounded PNG
/// decoder inside the worker slot (which returns `DecodeFailed`).
fn parse_png_ihdr_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let ihdr_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if ihdr_len != 13 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if w > 0 && h > 0 {
        Some((w, h))
    } else {
        None
    }
}

/// Cheap header-only dimension pre-check for allowlisted PNG/JPEG inputs executed before spawning
/// a decode worker (for byte slices) and before pixel decoding (for files).
///
/// Parses dimensions strictly from fixed-size header bytes (PNG signature + first `IHDR` chunk;
/// JPEG bounded SOF scan) without invoking any image decoder or decompressing ancillary metadata.
/// Rejects provably over-cap PNG/JPEG images (`DimensionsTooLarge`) before entering the worker;
/// unreadable/corrupt streams pass through to the bounded decoder inside the worker slot.
fn precheck_header_bounds(bytes: &[u8], format: AllowedQrImageFormat) -> Result<(), QrImageError> {
    match format {
        AllowedQrImageFormat::Jpeg => {
            if let Some((w, h)) = parse_jpeg_sof_dimensions(bytes) {
                check_dimensions_for_allowed_format(AllowedQrImageFormat::Jpeg, w, h)?;
            }
            Ok(())
        }
        AllowedQrImageFormat::Png => {
            if let Some((w, h)) = parse_png_ihdr_dimensions(bytes) {
                check_dimensions_for_allowed_format(AllowedQrImageFormat::Png, w, h)?;
            }
            Ok(())
        }
    }
}

fn image_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    limits
}

/// Chunked `Read + BufRead + Seek` over an in-memory byte slice that checks the decode budget
/// and cancellation flag on every chunk read so synchronous image codecs (`png`, `jpeg`) abort
/// promptly instead of running past the deadline (Codex 2).
struct CancellableSliceReader<'a> {
    bytes: &'a [u8],
    pos: u64,
    started: Instant,
    budget: Duration,
    cancel: &'a AtomicBool,
}

impl<'a> CancellableSliceReader<'a> {
    fn new(
        bytes: &'a [u8],
        started: Instant,
        budget: Duration,
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            bytes,
            pos: 0,
            started,
            budget,
            cancel,
        }
    }

    #[inline]
    fn check(&self) -> io::Result<()> {
        if is_stopped(self.started, self.budget, self.cancel) {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "QR image decode timed out",
            ))
        } else {
            Ok(())
        }
    }

    #[inline]
    fn remaining(&self) -> &'a [u8] {
        let idx = usize::try_from(self.pos).unwrap_or(self.bytes.len());
        self.bytes.get(idx..).unwrap_or(&[])
    }
}

impl Read for CancellableSliceReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        let rem = self.remaining();
        let n = rem.len().min(buf.len()).min(CODEC_READ_CHUNK_BYTES);
        buf[..n].copy_from_slice(&rem[..n]);
        self.pos = self.pos.saturating_add(n as u64);
        Ok(n)
    }
}

impl BufRead for CancellableSliceReader<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.check()?;
        let rem = self.remaining();
        let n = rem.len().min(CODEC_READ_CHUNK_BYTES);
        Ok(&rem[..n])
    }

    fn consume(&mut self, amt: usize) {
        self.pos = self.pos.saturating_add(amt as u64);
    }
}

impl Seek for CancellableSliceReader<'_> {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        self.check()?;
        let next = match style {
            SeekFrom::Start(offset) => offset,
            SeekFrom::End(delta) => (self.bytes.len() as i128)
                .checked_add(i128::from(delta))
                .and_then(|v| u64::try_from(v).ok())
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "invalid seek position")
                })?,
            SeekFrom::Current(delta) => i128::from(self.pos)
                .checked_add(i128::from(delta))
                .and_then(|v| u64::try_from(v).ok())
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "invalid seek position")
                })?,
        };
        self.pos = next;
        Ok(self.pos)
    }
}

fn map_image_decode_error(
    err: ImageError,
    started: Instant,
    budget: Duration,
    cancel: &AtomicBool,
) -> QrImageError {
    match err {
        ImageError::IoError(io_err) if io_err.kind() == io::ErrorKind::TimedOut => {
            QrImageError::TimedOut
        }
        _ if is_stopped(started, budget, cancel) => QrImageError::TimedOut,
        ImageError::Limits(_) => QrImageError::DimensionsTooLarge,
        _ => QrImageError::DecodeFailed,
    }
}

fn map_png_decode_error(
    err: png::DecodingError,
    started: Instant,
    budget: Duration,
    cancel: &AtomicBool,
) -> QrImageError {
    match err {
        png::DecodingError::IoError(io_err) if io_err.kind() == io::ErrorKind::TimedOut => {
            QrImageError::TimedOut
        }
        _ if is_stopped(started, budget, cancel) => QrImageError::TimedOut,
        // Dimensions (`<= 8192×8192`) are already enforced before `read_info()`, so `png::Limits`
        // (`MAX_PNG_INTERNAL_LIMIT_BYTES = 8 MiB`) trips on oversized non-skipped PNG metadata
        // chunks such as `eXIf` rather than pixel dimensions (Claude 4).
        png::DecodingError::LimitsExceeded => QrImageError::MetadataTooLarge,
        _ => QrImageError::DecodeFailed,
    }
}

fn decode_bounded_to_gray(
    bytes: &[u8],
    format: AllowedQrImageFormat,
    started: Instant,
    budget: Duration,
    cancel: &AtomicBool,
) -> Result<GrayImage, QrImageError> {
    // Reject over-cap images from header dimensions before constructing a full decoder buffer
    // (critical for JPEG, whose `image` adapter copies the compressed stream in `JpegDecoder::new`).
    precheck_header_bounds(bytes, format)?;
    check_budget(started, budget, cancel)?;

    match format {
        AllowedQrImageFormat::Png => decode_bounded_png_to_gray(bytes, started, budget, cancel),
        AllowedQrImageFormat::Jpeg => {
            let decoded = decode_bounded_jpeg(bytes, started, budget, cancel)?;
            check_budget(started, budget, cancel)?;
            to_luma8_over_white(decoded, started, budget, cancel)
        }
    }
}

/// Decode a validated PNG stream strictly inside the worker slot under both `image::Limits`
/// (`max_alloc = 256 MiB`) and `png::Limits` (`8 MiB` internal metadata/row budget), ignoring
/// ancillary `iCCP` and text (`tEXt`/`zTXt`/`iTXt`) chunks completely so compressed metadata
/// bombs never decompress or allocate.
///
/// Non-interlaced PNGs stream row-by-row directly into an 8-bit `GrayImage` (peak `<= 64 MiB`
/// even for `8192×8192` RGBA/16-bit PNGs), checking deadline and cancellation every 4 KiB read
/// and every scanline. Interlaced/APNG streams decode the primary frame under the same limits.
fn decode_bounded_png_to_gray(
    bytes: &[u8],
    started: Instant,
    budget: Duration,
    cancel: &AtomicBool,
) -> Result<GrayImage, QrImageError> {
    let mut limits = image_limits();
    let mut decoder = png::Decoder::new_with_limits(
        CancellableSliceReader::new(bytes, started, budget, cancel),
        png::Limits {
            bytes: MAX_PNG_INTERNAL_LIMIT_BYTES,
        },
    );
    // QR decoding never uses ICC profiles or text chunks; skipping them ensures compressed
    // iCCP / zTXt / iTXt chunks are discarded without decompressing or allocating.
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_ignore_text_chunk(true);

    let header = decoder
        .read_header_info()
        .map_err(|err| map_png_decode_error(err, started, budget, cancel))?;
    let (w, h) = (header.width, header.height);
    if w == 0 || h == 0 {
        return Err(QrImageError::DecodeFailed);
    }
    check_dimensions_for_allowed_format(AllowedQrImageFormat::Png, w, h)?;
    limits
        .check_dimensions(w, h)
        .map_err(|err| map_image_decode_error(err, started, budget, cancel))?;

    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|err| map_png_decode_error(err, started, budget, cancel))?;
    check_budget(started, budget, cancel)?;

    let (w, h) = reader.info().size();
    if w == 0 || h == 0 {
        return Err(QrImageError::DecodeFailed);
    }
    check_dimensions_for_allowed_format(AllowedQrImageFormat::Png, w, h)?;
    limits
        .check_dimensions(w, h)
        .map_err(|err| map_image_decode_error(err, started, budget, cancel))?;

    let (color_type, bit_depth) = reader.output_color_type();
    if bit_depth != png::BitDepth::Eight {
        return Err(QrImageError::DecodeFailed);
    }
    let channels: usize = match color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return Err(QrImageError::DecodeFailed),
    };

    if !reader.info().interlaced && reader.info().frame_control.is_none() {
        let w_usize = usize::try_from(w).map_err(|_| QrImageError::DimensionsTooLarge)?;
        let h_usize = usize::try_from(h).map_err(|_| QrImageError::DimensionsTooLarge)?;
        let gray_len = w_usize
            .checked_mul(h_usize)
            .ok_or(QrImageError::DimensionsTooLarge)?;
        let line_len = reader
            .output_line_size(w)
            .ok_or(QrImageError::DimensionsTooLarge)?;
        if line_len != w_usize.saturating_mul(channels) {
            return Err(QrImageError::DecodeFailed);
        }
        let total_alloc = gray_len
            .checked_add(line_len)
            .ok_or(QrImageError::DimensionsTooLarge)?;
        limits
            .reserve_usize(total_alloc)
            .map_err(|err| map_image_decode_error(err, started, budget, cancel))?;
        check_budget(started, budget, cancel)?;

        let mut row_buf = vec![0u8; line_len];
        let mut gray_raw = vec![0u8; gray_len];
        for y in 0..h_usize {
            check_budget(started, budget, cancel)?;
            let Some(_) = reader
                .read_row(&mut row_buf)
                .map_err(|err| map_png_decode_error(err, started, budget, cancel))?
            else {
                return Err(QrImageError::DecodeFailed);
            };
            let dst = &mut gray_raw[y * w_usize..(y + 1) * w_usize];
            match color_type {
                png::ColorType::Grayscale => dst.copy_from_slice(&row_buf),
                png::ColorType::GrayscaleAlpha => {
                    for (px, out) in row_buf.chunks_exact(2).zip(dst.iter_mut()) {
                        *out = luma_alpha_over_white(px[0], px[1]);
                    }
                }
                png::ColorType::Rgb => {
                    for (px, out) in row_buf.chunks_exact(3).zip(dst.iter_mut()) {
                        *out = rgb_to_luma(px[0], px[1], px[2]);
                    }
                }
                png::ColorType::Rgba => {
                    for (px, out) in row_buf.chunks_exact(4).zip(dst.iter_mut()) {
                        *out = rgba_over_white_luma(px[0], px[1], px[2], px[3]);
                    }
                }
                png::ColorType::Indexed => unreachable!(),
            }
        }
        // Drain and verify end of IDAT stream cleanly.
        if reader
            .read_row(&mut row_buf)
            .map_err(|err| map_png_decode_error(err, started, budget, cancel))?
            .is_some()
        {
            return Err(QrImageError::DecodeFailed);
        }
        return GrayImage::from_raw(w, h, gray_raw).ok_or(QrImageError::DecodeFailed);
    }

    // Interlaced (Adam7) or APNG default frame: assemble into a bounded output buffer under
    // `image::Limits` (`max_alloc = 256 MiB`) and convert in place to grayscale.
    let out_len = reader
        .output_buffer_size()
        .ok_or(QrImageError::DimensionsTooLarge)?;
    limits
        .reserve_usize(out_len)
        .map_err(|err| map_image_decode_error(err, started, budget, cancel))?;
    check_budget(started, budget, cancel)?;

    let mut buf = vec![0u8; out_len];
    let frame = reader
        .next_frame(&mut buf)
        .map_err(|err| map_png_decode_error(err, started, budget, cancel))?;
    buf.truncate(frame.buffer_size());

    let decoded = match color_type {
        png::ColorType::Grayscale => GrayImage::from_raw(w, h, buf)
            .map(DynamicImage::ImageLuma8)
            .ok_or(QrImageError::DecodeFailed)?,
        png::ColorType::GrayscaleAlpha => image::GrayAlphaImage::from_raw(w, h, buf)
            .map(DynamicImage::ImageLumaA8)
            .ok_or(QrImageError::DecodeFailed)?,
        png::ColorType::Rgb => image::RgbImage::from_raw(w, h, buf)
            .map(DynamicImage::ImageRgb8)
            .ok_or(QrImageError::DecodeFailed)?,
        png::ColorType::Rgba => image::RgbaImage::from_raw(w, h, buf)
            .map(DynamicImage::ImageRgba8)
            .ok_or(QrImageError::DecodeFailed)?,
        png::ColorType::Indexed => return Err(QrImageError::DecodeFailed),
    };
    check_budget(started, budget, cancel)?;
    to_luma8_over_white(decoded, started, budget, cancel)
}

fn decode_bounded_jpeg(
    bytes: &[u8],
    started: Instant,
    budget: Duration,
    cancel: &AtomicBool,
) -> Result<DynamicImage, QrImageError> {
    let mut reader = ImageReader::with_format(
        CancellableSliceReader::new(bytes, started, budget, cancel),
        ImageFormat::Jpeg,
    );
    let mut limits = image_limits();
    reader.limits(limits.clone());

    let mut decoder = reader
        .into_decoder()
        .map_err(|err| map_image_decode_error(err, started, budget, cancel))?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 {
        return Err(QrImageError::DecodeFailed);
    }
    check_dimensions_for_allowed_format(AllowedQrImageFormat::Jpeg, w, h)?;

    limits
        .reserve(decoder.total_bytes())
        .map_err(|err| map_image_decode_error(err, started, budget, cancel))?;
    decoder
        .set_limits(limits)
        .map_err(|err| map_image_decode_error(err, started, budget, cancel))?;
    check_budget(started, budget, cancel)?;

    // Note on scaled decoding (E3 fix 1b): `image = "=0.25.10"` (and its pinned `zune-jpeg 0.5.15`
    // backend) does not implement JPEG DCT-scaled decoding, so JPEG relies on
    // `MAX_NON_COOPERATIVE_IMAGE_PIXELS` enforced above before `from_decoder` runs.
    DynamicImage::from_decoder(decoder)
        .map_err(|err| map_image_decode_error(err, started, budget, cancel))
}

#[inline]
fn luma_alpha_over_white(l: u8, a: u8) -> u8 {
    let l = u32::from(l);
    let a = u32::from(a);
    let inv = 255 - a;
    ((l * a + 255 * inv + 127) / 255).min(255) as u8
}

#[inline]
fn rgb_to_luma(r: u8, g: u8, b: u8) -> u8 {
    let r = u32::from(r);
    let g = u32::from(g);
    let b = u32::from(b);
    ((77 * r + 150 * g + 29 * b + 128) >> 8).min(255) as u8
}

#[inline]
fn rgba_over_white_luma(r: u8, g: u8, b: u8, a: u8) -> u8 {
    let r = u32::from(r);
    let g = u32::from(g);
    let b = u32::from(b);
    let a = u32::from(a);
    let inv = 255 - a;
    let r = (r * a + 255 * inv + 127) / 255;
    let g = (g * a + 255 * inv + 127) / 255;
    let b = (b * a + 255 * inv + 127) / 255;
    ((77 * r + 150 * g + 29 * b + 128) >> 8).min(255) as u8
}

/// Converts a decoded `DynamicImage` by value into an 8-bit grayscale buffer, compositing alpha
/// over white so transparent QR PNGs keep white quiet zones instead of turning solid black.
///
/// Converts common 8-bit buffers (`Rgba8`, `LumaA8`, `Rgb8`) **in place** inside their existing
/// pixel `Vec<u8>` to avoid cloning a 256 MiB RGBA8 buffer on `8192×8192` images, checking the
/// decode budget and cancellation flag periodically across every pixel format.
fn to_luma8_over_white(
    img: DynamicImage,
    started: Instant,
    budget: Duration,
    cancel: &AtomicBool,
) -> Result<GrayImage, QrImageError> {
    match img {
        DynamicImage::ImageLuma8(gray) => Ok(gray),
        DynamicImage::ImageLumaA8(la) => {
            let (w, h) = la.dimensions();
            let count = (w as usize) * (h as usize);
            let mut buf = la.into_raw();
            for i in 0..count {
                if i & 0xFFFF == 0 {
                    check_budget(started, budget, cancel)?;
                }
                buf[i] = luma_alpha_over_white(buf[i * 2], buf[i * 2 + 1]);
            }
            buf.truncate(count);
            buf.shrink_to_fit();
            Ok(GrayImage::from_raw(w, h, buf).expect("exact luma buffer size"))
        }
        DynamicImage::ImageRgb8(rgb) => {
            let (w, h) = rgb.dimensions();
            let count = (w as usize) * (h as usize);
            let mut buf = rgb.into_raw();
            for i in 0..count {
                if i & 0xFFFF == 0 {
                    check_budget(started, budget, cancel)?;
                }
                buf[i] = rgb_to_luma(buf[i * 3], buf[i * 3 + 1], buf[i * 3 + 2]);
            }
            buf.truncate(count);
            buf.shrink_to_fit();
            Ok(GrayImage::from_raw(w, h, buf).expect("exact luma buffer size"))
        }
        DynamicImage::ImageRgba8(rgba) => {
            rgba8_to_luma8_over_white_in_place(rgba, started, budget, cancel)
        }
        other => {
            let (w, h) = other.dimensions();
            let mut out = GrayImage::new(w, h);
            for y in 0..h {
                if y & 0x0F == 0 {
                    check_budget(started, budget, cancel)?;
                }
                for x in 0..w {
                    let [r, g, b, a] = other.get_pixel(x, y).0;
                    out.put_pixel(x, y, Luma([rgba_over_white_luma(r, g, b, a)]));
                }
            }
            Ok(out)
        }
    }
}

fn rgba8_to_luma8_over_white_in_place(
    rgba: image::RgbaImage,
    started: Instant,
    budget: Duration,
    cancel: &AtomicBool,
) -> Result<GrayImage, QrImageError> {
    let (w, h) = rgba.dimensions();
    let count = (w as usize) * (h as usize);
    let mut buf = rgba.into_raw();
    for i in 0..count {
        if i & 0xFFFF == 0 {
            check_budget(started, budget, cancel)?;
        }
        let base = i * 4;
        buf[i] = rgba_over_white_luma(buf[base], buf[base + 1], buf[base + 2], buf[base + 3]);
    }
    buf.truncate(count);
    buf.shrink_to_fit();
    Ok(GrayImage::from_raw(w, h, buf).expect("exact luma buffer size"))
}

fn fit_dimensions(w: u32, h: u32, max_dim: u32) -> (u32, u32) {
    let longest = w.max(h);
    if longest <= max_dim || longest == 0 {
        return (w, h);
    }
    let new_w = ((u64::from(w) * u64::from(max_dim)) / u64::from(longest)).max(1) as u32;
    let new_h = ((u64::from(h) * u64::from(max_dim)) / u64::from(longest)).max(1) as u32;
    (new_w, new_h)
}

/// Marker payload used exclusively to unwind silently (via `resume_unwind`, skipping the default
/// panic hook) out of synchronous `imageops::resize` / `rqrr` loops the instant the wall-clock
/// decode budget or cancellation flag trips (Codex 2 / Claude / Agy 4).
struct DecodeBudgetExceeded;

/// Zero-copy `GenericImageView` over a `GrayImage` that aborts `image::imageops::resize` promptly
/// when the decode budget or cancellation flag trips, without cloning the source buffer.
struct BoundedGrayView<'a> {
    inner: &'a GrayImage,
    started: Instant,
    budget: Duration,
    cancel: &'a AtomicBool,
    ops: Cell<u32>,
}

impl<'a> BoundedGrayView<'a> {
    fn new(
        inner: &'a GrayImage,
        started: Instant,
        budget: Duration,
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            inner,
            started,
            budget,
            cancel,
            ops: Cell::new(0),
        }
    }

    #[inline]
    fn tick(&self) {
        let next = self.ops.get().wrapping_add(1);
        self.ops.set(next);
        if next & 0x0FFF == 0 && is_stopped(self.started, self.budget, self.cancel) {
            std::panic::resume_unwind(Box::new(DecodeBudgetExceeded));
        }
    }
}

impl GenericImageView for BoundedGrayView<'_> {
    type Pixel = Luma<u8>;

    #[inline]
    fn dimensions(&self) -> (u32, u32) {
        self.inner.dimensions()
    }

    #[inline]
    fn get_pixel(&self, x: u32, y: u32) -> Self::Pixel {
        self.tick();
        *self.inner.get_pixel(x, y)
    }
}

fn resize_bounded(
    gray: &GrayImage,
    new_w: u32,
    new_h: u32,
    filter: FilterType,
    started: Instant,
    budget: Duration,
    cancel: &AtomicBool,
) -> Result<GrayImage, QrImageError> {
    check_budget(started, budget, cancel)?;
    let view = BoundedGrayView::new(gray, started, budget, cancel);
    match catch_unwind(AssertUnwindSafe(move || {
        image::imageops::resize(&view, new_w, new_h, filter)
    })) {
        Ok(resized) => Ok(resized),
        Err(payload) => {
            if payload.is::<DecodeBudgetExceeded>() || is_stopped(started, budget, cancel) {
                Err(QrImageError::TimedOut)
            } else {
                Err(QrImageError::DecodeFailed)
            }
        }
    }
}

/// `GrayImage` wrapper implementing `image::GenericImage` / `GenericImageView` (and therefore
/// `rqrr::ImageBuffer`) so deadline and cancellation checks execute *inside* `rqrr::PreparedImage::prepare`,
/// `detect_grids`, `find_groupings` (before every `image_copy = self.clone()`), and `decode`.
struct BoundedGrayImage {
    inner: GrayImage,
    started: Instant,
    budget: Duration,
    cancel: Arc<AtomicBool>,
    ops: Cell<u32>,
}

impl BoundedGrayImage {
    fn from_gray(
        gray: &GrayImage,
        invert: bool,
        started: Instant,
        budget: Duration,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, QrImageError> {
        check_budget(started, budget, &cancel)?;
        let (w, h) = gray.dimensions();
        let src = gray.as_raw();
        let mut raw = Vec::with_capacity(src.len());
        if invert {
            for chunk in src.chunks(65_536) {
                check_budget(started, budget, &cancel)?;
                raw.extend(chunk.iter().map(|&p| 255u8.wrapping_sub(p)));
            }
        } else {
            for chunk in src.chunks(65_536) {
                check_budget(started, budget, &cancel)?;
                raw.extend_from_slice(chunk);
            }
        }
        let inner = GrayImage::from_raw(w, h, raw).expect("exact gray buffer size");
        Ok(Self {
            inner,
            started,
            budget,
            cancel,
            ops: Cell::new(0),
        })
    }

    #[inline]
    fn check_now(&self) {
        if is_stopped(self.started, self.budget, &self.cancel) {
            // `resume_unwind` unwinds cleanly to `catch_unwind` without invoking the default
            // panic hook (avoiding stderr noise on normal decode timeouts).
            std::panic::resume_unwind(Box::new(DecodeBudgetExceeded));
        }
    }

    #[inline]
    fn tick(&self) {
        let next = self.ops.get().wrapping_add(1);
        self.ops.set(next);
        if next & 0x0FFF == 0 {
            self.check_now();
        }
    }
}

impl Clone for BoundedGrayImage {
    fn clone(&self) -> Self {
        self.check_now();
        Self {
            inner: self.inner.clone(),
            started: self.started,
            budget: self.budget,
            cancel: self.cancel.clone(),
            ops: Cell::new(0),
        }
    }
}

impl GenericImageView for BoundedGrayImage {
    type Pixel = Luma<u8>;

    #[inline]
    fn dimensions(&self) -> (u32, u32) {
        self.inner.dimensions()
    }

    #[inline]
    fn get_pixel(&self, x: u32, y: u32) -> Self::Pixel {
        self.tick();
        *self.inner.get_pixel(x, y)
    }
}

impl GenericImage for BoundedGrayImage {
    #[inline]
    fn get_pixel_mut(&mut self, x: u32, y: u32) -> &mut Self::Pixel {
        self.tick();
        self.inner.get_pixel_mut(x, y)
    }

    #[inline]
    fn put_pixel(&mut self, x: u32, y: u32, pixel: Self::Pixel) {
        self.tick();
        self.inner.put_pixel(x, y, pixel);
    }

    #[inline]
    fn blend_pixel(&mut self, x: u32, y: u32, pixel: Self::Pixel) {
        self.tick();
        #[allow(deprecated)]
        self.inner.blend_pixel(x, y, pixel);
    }
}

/// Run both a normal grayscale pass and an inverted grayscale pass so both light-background and
/// dark-background / inverted QRs (including mixed multi-QR screenshots) are detected.
///
/// A valid hit decoded in pass 1 (normal) is NEVER discarded if pass 2 (inverted) hits the time
/// budget or cancellation flag.
fn scan_gray_normal_and_inverted(
    gray: &GrayImage,
    started: Instant,
    budget: Duration,
    cancel: &Arc<AtomicBool>,
    partial: &Mutex<Vec<Zeroizing<String>>>,
) -> Result<Vec<Zeroizing<String>>, QrImageError> {
    let mut payloads: Vec<Zeroizing<String>> = Vec::new();

    check_budget(started, budget, cancel)?;
    scan_single_pass(gray, false, started, budget, cancel, &mut payloads)?;

    if !payloads.is_empty() {
        // Publish pass-1 hits immediately so even if pass 2 exceeds the worker wall-clock
        // `recv_timeout`, the caller recovers pass 1's valid QR(s) without discarding them.
        let mut guard = partial.lock().unwrap_or_else(PoisonError::into_inner);
        guard.extend(payloads.iter().cloned());
    }

    if is_stopped(started, budget, cancel) {
        return if !payloads.is_empty() {
            Ok(payloads)
        } else {
            Err(QrImageError::TimedOut)
        };
    }

    match scan_single_pass(gray, true, started, budget, cancel, &mut payloads) {
        Ok(()) => Ok(payloads),
        Err(QrImageError::TimedOut) if !payloads.is_empty() => Ok(payloads),
        Err(err) => Err(err),
    }
}

fn scan_single_pass(
    gray: &GrayImage,
    invert: bool,
    started: Instant,
    budget: Duration,
    cancel: &Arc<AtomicBool>,
    out: &mut Vec<Zeroizing<String>>,
) -> Result<(), QrImageError> {
    let bounded = BoundedGrayImage::from_gray(gray, invert, started, budget, cancel.clone())?;
    let pass_result = catch_unwind(AssertUnwindSafe(move || {
        let mut prepared = rqrr::PreparedImage::prepare(bounded);
        if is_stopped(started, budget, cancel) {
            return Err(QrImageError::TimedOut);
        }
        let grids = prepared.detect_grids();
        let mut found: Vec<Zeroizing<String>> = Vec::new();
        for grid in grids {
            if is_stopped(started, budget, cancel) {
                if !found.is_empty() {
                    return Ok(found);
                }
                return Err(QrImageError::TimedOut);
            }
            if let Ok((_meta, text)) = grid.decode() {
                let text = Zeroizing::new(text);
                if !text.is_empty() {
                    found.push(text);
                }
            }
        }
        Ok(found)
    }));

    match pass_result {
        Ok(Ok(mut found)) => {
            out.append(&mut found);
            Ok(())
        }
        Ok(Err(err)) => Err(err),
        Err(payload) => {
            if payload.is::<DecodeBudgetExceeded>() {
                Err(QrImageError::TimedOut)
            } else {
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{
        ColorType, ImageEncoder, ImageFormat, Luma, LumaA, Rgb, RgbImage, Rgba, RgbaImage,
        codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder},
    };
    use std::io::Cursor;

    fn lock_worker_pool_tests() -> std::sync::MutexGuard<'static, ()> {
        static TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        TEST_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_for_workers_to_drain(limit: Duration) -> Duration {
        let started = Instant::now();
        while active_decode_workers() != 0 && started.elapsed() < limit {
            thread::sleep(Duration::from_millis(5));
        }
        started.elapsed()
    }

    /// Build a syntactically valid baseline 4:2:0 YCbCr JPEG of arbitrary dimensions `(w, h)` in a
    /// few milliseconds without running pure-Rust FDCT in debug mode.
    ///
    /// When `with_ac` is `true`, every 8×8 luma block includes a non-zero AC coefficient so
    /// `zune-jpeg` executes full 8×8 IDCT instead of its zero-AC shortcut (true worst-case CPU).
    fn generate_valid_baseline_jpeg(w: u16, h: u16, with_ac: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(256 * 1024);
        // SOI
        out.extend_from_slice(&[0xFF, 0xD8]);
        // DQT (table 0, 8-bit, all 16s)
        out.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x43, 0x00]);
        out.extend_from_slice(&[16u8; 64]);
        // SOF0 (baseline DCT, 8-bit, 3 components YCbCr 4:2:0)
        out.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&[
            0x03, // 3 components
            0x01, 0x22, 0x00, // Y: 2x2 sampling, quant 0
            0x02, 0x11, 0x00, // Cb: 1x1 sampling, quant 0
            0x03, 0x11, 0x00, // Cr: 1x1 sampling, quant 0
        ]);
        // DHT DC table 0: 1 symbol of length 1 -> symbol 0x00 (DC diff = 0) encoded as bit `0`.
        out.extend_from_slice(&[
            0xFF, 0xC4, 0x00, 0x14, 0x00, // class=0 (DC), id=0
            1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 1 code of len 1
            0x00, // symbol 0x00 (cat 0)
        ]);
        // DHT AC table 0:
        //   len 1: symbol 0x00 (EOB) -> bit `0`
        //   len 2: symbol 0x01 (run=0, size=1) -> bits `10` (followed by 1 value bit `1` => +1)
        out.extend_from_slice(&[
            0xFF, 0xC4, 0x00, 0x15, 0x10, // class=1 (AC), id=0
            1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 1 of len 1, 1 of len 2
            0x00, 0x01,
        ]);
        // SOS
        out.extend_from_slice(&[
            0xFF, 0xDA, 0x00, 0x0C, 0x03, // 3 components
            0x01, 0x00, 0x02, 0x00, 0x03, 0x00, // all use DC 0, AC 0
            0x00, 0x3F, 0x00, // Ss=0, Se=63, Ah/Al=0
        ]);

        // Entropy-coded MCU stream: 4:2:0 has 6 blocks per 16×16 MCU (4 Y + 1 Cb + 1 Cr).
        let mcu_cols = usize::from(w).div_ceil(16);
        let mcu_rows = usize::from(h).div_ceil(16);
        let total_mcus = mcu_cols * mcu_rows;
        if with_ac {
            // Each Y block: DC=0 (`0`), AC=(run=0,size=1,val=+1) (`101`), EOB (`0`) => 5 bits `01010`
            // Each Cb/Cr block: DC=0 (`0`), EOB (`0`) => 2 bits `00`
            // Per MCU: 4×5 + 2×2 = 24 bits = 3 exact bytes: `01010_010 10_01010_0 1010_00_00`!
            // None of these bytes is 0xFF, so no JPEG byte-stuffing is required.
            let mcu_bytes = [0b0101_0010u8, 0b1001_0100u8, 0b1010_0000u8];
            out.reserve(total_mcus * 3 + 2);
            for _ in 0..total_mcus {
                out.extend_from_slice(&mcu_bytes);
            }
        } else {
            // Each block: DC=0 (`0`) + EOB (`0`) => 2 zero bits; 6 blocks/MCU = 12 zero bits.
            let total_bits = total_mcus * 12;
            let zero_bytes = total_bits.div_ceil(8);
            out.resize(out.len() + zero_bytes, 0u8);
        }
        // EOI
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    /// Build a syntactically valid lossless WebP (`VP8L`) of arbitrary dimensions `(w, h)` (`<= 16384`)
    /// in microseconds using 1-symbol simple prefix trees (0 data bits per pixel; decoder still
    /// allocates and fills all `w × h` pixels).
    fn generate_valid_lossless_webp(w: u32, h: u32) -> Vec<u8> {
        assert!((1..=16_384).contains(&w) && (1..=16_384).contains(&h));
        let mut bits: u128 = 0;
        let mut nbits: u32 = 0;
        let mut push_lsb = |val: u32, len: u32| {
            bits |= u128::from(val) << nbits;
            nbits += len;
        };
        // VP8L bitstream header: (w-1):14, (h-1):14, alpha_is_used=0:1, version=0:3.
        push_lsb(w - 1, 14);
        push_lsb(h - 1, 14);
        push_lsb(0, 1);
        push_lsb(0, 3);
        // No transforms (0), no color cache (0), no meta huffman (0).
        push_lsb(0, 1);
        push_lsb(0, 1);
        push_lsb(0, 1);
        // 5 simple 1-symbol prefix trees: G=240, R=240, B=240, A=255, Dist=0.
        for sym in [240u32, 240, 240, 255, 0] {
            push_lsb(1, 1); // is_simple = 1
            push_lsb(0, 1); // num_symbols - 1 = 0 (1 symbol)
            push_lsb(1, 1); // is_first_8bits = 1
            push_lsb(sym, 8);
        }

        let bit_bytes = nbits.div_ceil(8) as usize;
        let mut vp8l = Vec::with_capacity(1 + bit_bytes);
        vp8l.push(0x2F); // VP8L signature
        for byte_idx in 0..bit_bytes {
            vp8l.push(((bits >> (byte_idx * 8)) & 0xFF) as u8);
        }

        let chunk_len = vp8l.len() as u32;
        let padded_len = vp8l.len() + (vp8l.len() % 2);
        let riff_size = (4 + 8 + padded_len) as u32;
        let mut out = Vec::with_capacity(12 + 8 + padded_len);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_size.to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend_from_slice(b"VP8L");
        out.extend_from_slice(&chunk_len.to_le_bytes());
        out.extend_from_slice(&vp8l);
        if vp8l.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    /// Build a syntactically valid progressive 4:2:0 YCbCr JPEG (`SOF2`) of arbitrary dimensions
    /// `(w, h)` with a DC scan + AC scans so `zune-jpeg` runs its full progressive pipeline
    /// (`decode_mcu_ycbcr_progressive` + `finish_progressive_decoding`).
    fn generate_valid_progressive_jpeg(w: u16, h: u16) -> Vec<u8> {
        let mut out = Vec::with_capacity(256 * 1024);
        // SOI
        out.extend_from_slice(&[0xFF, 0xD8]);
        // DQT (table 0, 8-bit, all 16s)
        out.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x43, 0x00]);
        out.extend_from_slice(&[16u8; 64]);
        // SOF2 (progressive DCT, 8-bit, 3 components YCbCr 4:2:0)
        out.extend_from_slice(&[0xFF, 0xC2, 0x00, 0x11, 0x08]);
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&[
            0x03, 0x01, 0x22, 0x00, // Y: 2x2
            0x02, 0x11, 0x00, // Cb: 1x1
            0x03, 0x11, 0x00, // Cr: 1x1
        ]);
        // DHT DC table 0: bit `0` -> symbol 0x00 (DC diff = 0)
        out.extend_from_slice(&[
            0xFF, 0xC4, 0x00, 0x14, 0x00, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00,
        ]);
        // DHT AC table 0: bit `0` -> symbol 0x00 (EOB1)
        out.extend_from_slice(&[
            0xFF, 0xC4, 0x00, 0x14, 0x10, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00,
        ]);
        // Scan 1: interleaved DC first scan (Ss=0, Se=0, Ah=0, Al=1): 6 zero bits per 16×16 MCU.
        out.extend_from_slice(&[
            0xFF, 0xDA, 0x00, 0x0C, 0x03, 0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01,
        ]);
        let mcu_cols = usize::from(w).div_ceil(16);
        let mcu_rows = usize::from(h).div_ceil(16);
        let total_mcus = mcu_cols * mcu_rows;
        out.resize(out.len() + (total_mcus * 6).div_ceil(8), 0u8);
        // Scans 2..4: non-interleaved AC first scans (Ss=1, Se=63, Ah=0, Al=1) for Y, Cb, Cr.
        for (comp_id, bw, bh) in [
            (0x01u8, usize::from(w).div_ceil(8), usize::from(h).div_ceil(8)),
            (0x02u8, mcu_cols, mcu_rows),
            (0x03u8, mcu_cols, mcu_rows),
        ] {
            out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, comp_id, 0x00, 0x01, 0x3F, 0x01]);
            out.resize(out.len() + (bw * bh).div_ceil(8), 0u8);
        }
        // Scan 5: interleaved DC refinement scan (Ss=0, Se=0, Ah=1, Al=0): 6 zero bits per MCU.
        out.extend_from_slice(&[
            0xFF, 0xDA, 0x00, 0x0C, 0x03, 0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x00, 0x00, 0x10,
        ]);
        out.resize(out.len() + (total_mcus * 6).div_ceil(8), 0u8);
        // Scans 6..8: non-interleaved AC refinement scans (Ss=1, Se=63, Ah=1, Al=0) for Y, Cb, Cr.
        for (comp_id, bw, bh) in [
            (0x01u8, usize::from(w).div_ceil(8), usize::from(h).div_ceil(8)),
            (0x02u8, mcu_cols, mcu_rows),
            (0x03u8, mcu_cols, mcu_rows),
        ] {
            out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, comp_id, 0x00, 0x01, 0x3F, 0x10]);
            out.resize(out.len() + (bw * bh).div_ceil(8), 0u8);
        }
        // EOI
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    fn encode_fast_rgba_png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, Rgba([240, 240, 240, 255]));
        let mut out = Vec::new();
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::Sub)
            .write_image(img.as_raw(), w, h, ColorType::Rgba8.into())
            .expect("encode fast RGBA PNG");
        out
    }

    #[test]
    fn to_luma8_over_white_converts_in_place_across_pixel_formats() {
        let started = Instant::now();
        let budget = Duration::from_secs(5);
        let cancel = AtomicBool::new(false);

        // RGBA8: transparent black (alpha=0) -> white (255); opaque black -> 0; 50% black -> ~128.
        let mut rgba = RgbaImage::new(3, 1);
        rgba.put_pixel(0, 0, Rgba([0, 0, 0, 0]));
        rgba.put_pixel(1, 0, Rgba([0, 0, 0, 255]));
        rgba.put_pixel(2, 0, Rgba([0, 0, 0, 128]));
        let g = to_luma8_over_white(DynamicImage::ImageRgba8(rgba), started, budget, &cancel)
            .expect("rgba8");
        assert_eq!(g.get_pixel(0, 0).0[0], 255);
        assert_eq!(g.get_pixel(1, 0).0[0], 0);
        assert!((125..=130).contains(&g.get_pixel(2, 0).0[0]));

        // LumaA8: transparent black -> 255; opaque black -> 0.
        let mut la = image::GrayAlphaImage::new(2, 1);
        la.put_pixel(0, 0, LumaA([0, 0]));
        la.put_pixel(1, 0, LumaA([0, 255]));
        let g_la = to_luma8_over_white(DynamicImage::ImageLumaA8(la), started, budget, &cancel)
            .expect("luma_a8");
        assert_eq!(g_la.get_pixel(0, 0).0[0], 255);
        assert_eq!(g_la.get_pixel(1, 0).0[0], 0);

        // RGB8: pure white -> 255; pure black -> 0.
        let mut rgb = RgbImage::new(2, 1);
        rgb.put_pixel(0, 0, Rgb([255, 255, 255]));
        rgb.put_pixel(1, 0, Rgb([0, 0, 0]));
        let g_rgb = to_luma8_over_white(DynamicImage::ImageRgb8(rgb), started, budget, &cancel)
            .expect("rgb8");
        assert_eq!(g_rgb.get_pixel(0, 0).0[0], 255);
        assert_eq!(g_rgb.get_pixel(1, 0).0[0], 0);

        // Luma8: pass-through.
        let luma = GrayImage::from_pixel(2, 2, Luma([42]));
        let g_luma = to_luma8_over_white(DynamicImage::ImageLuma8(luma), started, budget, &cancel)
            .expect("luma8");
        assert_eq!(g_luma.get_pixel(1, 1).0[0], 42);
    }

    #[test]
    fn worker_recovers_pass_1_hit_when_pass_2_times_out() {
        let _guard = lock_worker_pool_tests();
        assert_eq!(active_decode_workers(), 0);

        let (_, code) = hermes_core::p2p::invite::encode_invite_code(
            &"ab".repeat(32),
            &[0x11; 32],
            4_000_000_000,
            Some("PassOne"),
            None,
        )
        .unwrap();
        let link = format!("hermes-p2p://pair?code={code}");
        let cancel = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let budget = Duration::from_millis(80);
        let link_for_worker = link.clone();
        let worker_exited = Arc::new(AtomicBool::new(false));
        let worker_exited_flag = worker_exited.clone();

        // Simulate pass 1 publishing a valid QR hit, then pass 2 stalling past the deadline.
        let decoded = run_bounded_worker(
            started,
            budget,
            cancel,
            None,
            move |worker_cancel, partial| {
                {
                    let mut guard = partial.lock().unwrap_or_else(PoisonError::into_inner);
                    guard.push(Zeroizing::new(link_for_worker));
                }
                // Stall until cancelled by the timeout, simulating a slow inverted pass.
                let deadline = Instant::now() + Duration::from_secs(2);
                while !worker_cancel.load(Ordering::Acquire) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(10));
                }
                worker_exited_flag.store(true, Ordering::Release);
                Err(QrImageError::TimedOut)
            },
            1_000,
        )
        .expect("pass-1 valid hit must NEVER be discarded when pass 2 times out");

        match decoded {
            QrDecodeResult::Single(parsed) => {
                assert_eq!(parsed.preview.name_hint.as_deref(), Some("PassOne"));
                assert_eq!(parsed.secret.reveal(), code);
            }
            other => panic!("expected Single, got {other:?}"),
        }

        let drain = wait_for_workers_to_drain(Duration::from_millis(500));
        assert!(
            worker_exited.load(Ordering::Acquire),
            "timed-out pass-2 worker must observe cancel and exit promptly"
        );
        assert_eq!(
            active_decode_workers(),
            0,
            "pass-2 worker slot must drain to 0 (waited {drain:?})"
        );
    }

    #[test]
    fn fallback_runs_inside_bounded_worker_with_timeout_cancellation_and_slot_ownership() {
        let _guard = lock_worker_pool_tests();
        assert_eq!(active_decode_workers(), 0);

        let mut blank_png = Vec::new();
        DynamicImage::ImageLuma8(GrayImage::from_pixel(64, 64, Luma([240])))
            .write_to(&mut Cursor::new(&mut blank_png), ImageFormat::Png)
            .unwrap();

        // 1. Cooperative slow fallback (would run 800 ms) under 100 ms budget MUST:
        //    - execute inside the bounded worker pool (`active_decode_workers() >= 1`),
        //    - return `TimedOut` near 100 ms (NOT 800 ms),
        //    - receive `cancel == true` and exit promptly.
        let saw_slot = Arc::new(AtomicBool::new(false));
        let saw_cancel = Arc::new(AtomicBool::new(false));
        let fallback_exited = Arc::new(AtomicBool::new(false));
        let saw_slot_w = saw_slot.clone();
        let saw_cancel_w = saw_cancel.clone();
        let fallback_exited_w = fallback_exited.clone();

        let started = Instant::now();
        let err = decode_qr_image_bytes_with_fallback(
            &blank_png,
            Duration::from_millis(100),
            1_000,
            Some(move |_: &[u8], _rem: Duration, cancel: &AtomicBool| {
                saw_slot_w.store(active_decode_workers() >= 1, Ordering::Release);
                let stop_at = Instant::now() + Duration::from_millis(800);
                while Instant::now() < stop_at {
                    if cancel.load(Ordering::Acquire) {
                        saw_cancel_w.store(true, Ordering::Release);
                        fallback_exited_w.store(true, Ordering::Release);
                        return Err(FallbackError::TimedOut);
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                fallback_exited_w.store(true, Ordering::Release);
                Ok(Vec::new())
            }),
        )
        .expect_err("slow fallback must time out near 100 ms budget");
        let elapsed = started.elapsed();

        assert_eq!(err, QrImageError::TimedOut);
        assert!(
            elapsed < Duration::from_millis(450),
            "caller must return promptly near 100 ms budget, took {elapsed:?}"
        );
        assert!(
            saw_slot.load(Ordering::Acquire),
            "fallback must execute inside a bounded worker slot"
        );
        wait_for_workers_to_drain(Duration::from_millis(500));
        assert!(
            saw_cancel.load(Ordering::Acquire),
            "fallback must observe cancel flag on timeout"
        );
        assert!(
            fallback_exited.load(Ordering::Acquire),
            "fallback worker must exit promptly after timeout"
        );
        assert_eq!(active_decode_workers(), 0);

        // 2. External cancellation aborts promptly even when budget is generous (5 s).
        let ext_cancel = Arc::new(AtomicBool::new(false));
        let ext_cancel_trigger = ext_cancel.clone();
        let ext_fallback_entered = Arc::new(AtomicBool::new(false));
        let ext_fallback_entered_w = ext_fallback_entered.clone();
        let ext_fallback_entered_t = ext_fallback_entered.clone();
        let ext_fallback_exited = Arc::new(AtomicBool::new(false));
        let ext_fallback_exited_w = ext_fallback_exited.clone();
        thread::spawn(move || {
            let wait_limit = Instant::now() + Duration::from_secs(2);
            while !ext_fallback_entered_t.load(Ordering::Acquire) && Instant::now() < wait_limit {
                thread::sleep(Duration::from_millis(2));
            }
            thread::sleep(Duration::from_millis(30));
            ext_cancel_trigger.store(true, Ordering::Release);
        });

        let started_ext = Instant::now();
        let ext_err = decode_qr_image_bytes_cancellable(
            &blank_png,
            Duration::from_secs(5),
            1_000,
            ext_cancel,
            Some(move |_: &[u8], _rem: Duration, cancel: &AtomicBool| {
                ext_fallback_entered_w.store(true, Ordering::Release);
                let stop_at = Instant::now() + Duration::from_secs(2);
                while Instant::now() < stop_at {
                    if cancel.load(Ordering::Acquire) {
                        ext_fallback_exited_w.store(true, Ordering::Release);
                        return Err(FallbackError::TimedOut);
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                ext_fallback_exited_w.store(true, Ordering::Release);
                Ok(Vec::new())
            }),
        )
        .expect_err("external cancel must abort promptly");
        let elapsed_ext = started_ext.elapsed();
        assert_eq!(ext_err, QrImageError::TimedOut);
        assert!(
            elapsed_ext < Duration::from_millis(500),
            "external cancel must return promptly instead of waiting 5 s, took {elapsed_ext:?}"
        );
        wait_for_workers_to_drain(Duration::from_millis(500));
        assert!(ext_fallback_exited.load(Ordering::Acquire));
        assert_eq!(active_decode_workers(), 0);

        // 3. Uncooperative slow fallback (350 ms sleep ignoring cancel) under 80 ms budget:
        //    - caller STILL returns `TimedOut` near 80 ms (NOT 350 ms!),
        //    - worker holds its slot while draining (`active_decode_workers() == 1`),
        //    - a follow-up import while draining immediately reports
        //      `PreviousDecodeStillFinishing` instead of piling up a 2nd worker (Codex 1c),
        //    - once the draining worker exits, slot count returns to 0 and new imports succeed.
        let uncoop_done = Arc::new(AtomicBool::new(false));
        let uncoop_done_w = uncoop_done.clone();
        let uncoop_saw_slot = Arc::new(AtomicBool::new(false));
        let uncoop_saw_slot_w = uncoop_saw_slot.clone();
        let started_uncoop = Instant::now();
        let uncoop_err = decode_qr_image_bytes_with_fallback(
            &blank_png,
            Duration::from_millis(80),
            1_000,
            Some(move |_: &[u8], _rem: Duration, _cancel: &AtomicBool| {
                uncoop_saw_slot_w.store(active_decode_workers() >= 1, Ordering::Release);
                thread::sleep(Duration::from_millis(350));
                uncoop_done_w.store(true, Ordering::Release);
                Ok(Vec::new())
            }),
        )
        .expect_err("uncooperative slow fallback must still time out caller at budget");
        let elapsed_uncoop = started_uncoop.elapsed();
        assert_eq!(uncoop_err, QrImageError::TimedOut);
        assert!(
            elapsed_uncoop < Duration::from_millis(240),
            "caller must return near 80 ms budget even if fallback ignores cancel, took {elapsed_uncoop:?}"
        );
        assert!(uncoop_saw_slot.load(Ordering::Acquire));
        assert_eq!(
            active_decode_workers(),
            1,
            "timed-out worker must retain its slot until exit"
        );
        assert!(has_draining_decode_worker());

        // New import while previous worker is still draining must be rejected immediately
        // without spawning a second worker!
        let rejected_started = Instant::now();
        let busy_err = decode_qr_image_bytes_with_options(&blank_png, Duration::from_secs(3), 1_000)
            .expect_err("new import during drain must report PreviousDecodeStillFinishing");
        assert_eq!(busy_err, QrImageError::PreviousDecodeStillFinishing);
        assert!(
            busy_err
                .message()
                .to_ascii_lowercase()
                .contains("still finishing the previous image"),
            "unexpected busy message: {}",
            busy_err.message()
        );
        assert!(rejected_started.elapsed() < Duration::from_millis(50));
        assert_eq!(
            active_decode_workers(),
            1,
            "rejected import must not pile up an additional worker"
        );

        wait_for_workers_to_drain(Duration::from_secs(1));
        assert!(uncoop_done.load(Ordering::Acquire));
        assert_eq!(active_decode_workers(), 0);
        assert!(!has_draining_decode_worker());

        // Once the draining worker exits, a new import is admitted again.
        assert_eq!(
            decode_qr_image_bytes_with_options(&blank_png, Duration::from_secs(3), 1_000)
                .expect_err("blank PNG should decode and report NoQrFound"),
            QrImageError::NoQrFound
        );
        assert_eq!(active_decode_workers(), 0);
    }

    #[test]
    fn large_8192_rgba_png_aborts_codec_and_worker_promptly_on_tight_budget() {
        // Reproduce Codex 2: an accepted 8192×8192 RGBA8 PNG under a tight budget MUST return
        // `TimedOut` promptly AND abort the worker thread itself (inside PNG codec / luma / resize)
        // instead of letting the worker keep burning CPU for ~18 s in debug mode.
        // Encode outside the worker-pool test lock so sibling worker tests don't block on encoding.
        let png_bytes = encode_fast_rgba_png(8_192, 8_192);
        let png_len = png_bytes.len();
        assert!(
            png_len <= MAX_IMAGE_BYTES,
            "8192^2 test PNG must be within 16 MiB cap, got {png_len} bytes",
        );

        let _guard = lock_worker_pool_tests();
        assert_eq!(active_decode_workers(), 0);

        let started = Instant::now();
        let budget = Duration::from_millis(120);
        let cancel = Arc::new(AtomicBool::new(false));
        let (res, handle) = run_bounded_worker_with_handle(
            started,
            budget,
            cancel,
            None,
            move |worker_cancel, partial| {
                run_full_pipeline_on_bytes(
                    &png_bytes,
                    started,
                    budget,
                    1_000,
                    &worker_cancel,
                    &partial,
                    None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
                )
            },
            1_000,
        );
        let caller_elapsed = started.elapsed();

        assert_eq!(res.expect_err("must time out"), QrImageError::TimedOut);
        assert!(
            caller_elapsed < Duration::from_secs(1),
            "caller must return promptly near 120 ms budget, took {caller_elapsed:?}"
        );

        // Join the EXACT worker thread to prove it terminated cleanly right after timeout!
        let join_started = Instant::now();
        handle
            .expect("worker thread handle")
            .join()
            .expect("worker thread must exit cleanly without propagating panic");
        let join_elapsed = join_started.elapsed();
        eprintln!(
            "[worker-exit] 8192x8192 RGBA8 PNG ({png_len} bytes): caller={caller_elapsed:?}, worker_join={join_elapsed:?}, workers={}",
            active_decode_workers()
        );
        assert!(
            join_elapsed < Duration::from_secs(1),
            "8192^2 PNG decode worker must abort promptly instead of running past deadline; join took {join_elapsed:?}"
        );
        assert_eq!(active_decode_workers(), 0);
    }

    #[test]
    fn jpeg_sof_header_scanner_skips_exif_app1_thumbnail_and_reads_main_dimensions() {
        let mut base = generate_valid_baseline_jpeg(6_000, 4_000, false);
        // Inject an APP1 (EXIF) segment right after SOI containing a fake 160×120 SOF0 thumbnail
        // marker — the header scanner MUST skip over APP1 by segment length and read 6000×4000.
        let fake_thumb_sof = [0xFFu8, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x78, 0x00, 0xA0, 0x01, 0x01];
        let app1_len = (2 + 6 + fake_thumb_sof.len()) as u16;
        let mut with_exif = Vec::with_capacity(base.len() + 2 + usize::from(app1_len));
        with_exif.extend_from_slice(&base[..2]); // SOI
        with_exif.extend_from_slice(&[0xFF, 0xE1]); // APP1
        with_exif.extend_from_slice(&app1_len.to_be_bytes());
        with_exif.extend_from_slice(b"Exif\0\0");
        with_exif.extend_from_slice(&fake_thumb_sof);
        with_exif.extend_from_slice(&base[2..]);
        base.clear();

        assert_eq!(parse_jpeg_sof_dimensions(&with_exif), Some((6_000, 4_000)));
    }

    /// Build a crafted extended WebP (`VP8X`) advertising a tiny `canvas_w × canvas_h` canvas
    /// (e.g. `1×1`) while wrapping an oversized `frame_w × frame_h` `VP8L` payload (reproducing
    /// Codex's E4 canvas-mismatch bypass probe).
    fn generate_crafted_vp8x_canvas_mismatch_webp(
        canvas_w: u32,
        canvas_h: u32,
        frame_w: u32,
        frame_h: u32,
    ) -> Vec<u8> {
        let inner = generate_valid_lossless_webp(frame_w, frame_h);
        // Extract the `VP8L` chunk (header + payload + optional padding) starting at offset 12.
        let vp8l_chunk = &inner[12..];
        let mut vp8x_payload = [0u8; 10];
        let cw = canvas_w - 1;
        let ch = canvas_h - 1;
        vp8x_payload[4..7].copy_from_slice(&cw.to_le_bytes()[..3]);
        vp8x_payload[7..10].copy_from_slice(&ch.to_le_bytes()[..3]);

        let riff_size = (4 + 8 + vp8x_payload.len() + vp8l_chunk.len()) as u32;
        let mut out = Vec::with_capacity(12 + 8 + vp8x_payload.len() + vp8l_chunk.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_size.to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend_from_slice(b"VP8X");
        out.extend_from_slice(&(vp8x_payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&vp8x_payload);
        out.extend_from_slice(vp8l_chunk);
        out
    }

    /// Build a crafted extended WebP (`VP8X` 1×1 canvas + lossy `VP8 ` keyframe claiming
    /// `frame_w × frame_h`), matching the exact chunk structure of Codex's E4 probe.
    fn generate_crafted_vp8x_lossy_mismatch_webp(frame_w: u16, frame_h: u16) -> Vec<u8> {
        let vp8x_payload = [0u8; 10]; // flags=0, canvas 1×1 (width-1=0, height-1=0)
        // Minimal VP8 keyframe header: 3-byte frame tag (keyframe=0, show=1), 3-byte sync code
        // 0x9d 0x01 0x2a, 2-byte LE width, 2-byte LE height, plus dummy partition bytes.
        let mut vp8_payload = Vec::with_capacity(16);
        vp8_payload.extend_from_slice(&[0x10, 0x00, 0x00]);
        vp8_payload.extend_from_slice(&[0x9d, 0x01, 0x2a]);
        vp8_payload.extend_from_slice(&frame_w.to_le_bytes());
        vp8_payload.extend_from_slice(&frame_h.to_le_bytes());
        vp8_payload.extend_from_slice(&[0u8; 6]);

        let riff_size = (4 + 8 + vp8x_payload.len() + 8 + vp8_payload.len()) as u32;
        let mut out = Vec::with_capacity(12 + 8 + vp8x_payload.len() + 8 + vp8_payload.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_size.to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend_from_slice(b"VP8X");
        out.extend_from_slice(&(vp8x_payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&vp8x_payload);
        out.extend_from_slice(b"VP8 ");
        out.extend_from_slice(&(vp8_payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&vp8_payload);
        out
    }

    #[test]
    fn over_cap_jpeg_and_disallowed_formats_rejected_before_decode_and_largest_allowed_workers_exit_promptly() {
        let _guard = lock_worker_pool_tests();
        assert_eq!(active_decode_workers(), 0);

        // Sanity-check that our fast synthetic JPEG and WebP generators produce 100% valid
        // decodable images (not DecodeFailed).
        assert_eq!(
            image::load_from_memory(&generate_valid_baseline_jpeg(64, 64, false))
                .expect("valid solid JPEG")
                .dimensions(),
            (64, 64)
        );
        assert_eq!(
            image::load_from_memory(&generate_valid_baseline_jpeg(64, 64, true))
                .expect("valid AC JPEG")
                .dimensions(),
            (64, 64)
        );
        assert_eq!(
            image::load_from_memory(&generate_valid_progressive_jpeg(64, 64))
                .expect("valid progressive JPEG")
                .dimensions(),
            (64, 64)
        );
        assert_eq!(
            image::load_from_memory(&generate_valid_lossless_webp(64, 64))
                .expect("valid VP8L WebP")
                .dimensions(),
            (64, 64)
        );

        // 1. Over-cap 8192×8192 JPEG (valid bitstream) & 5000×5000 (25 MP) JPEG rejected from
        //    headers BEFORE spawning any decode worker, doing pixel work, or invoking fallback.
        let jpg_8192 = generate_valid_baseline_jpeg(8_192, 8_192, true);
        assert_eq!(parse_jpeg_sof_dimensions(&jpg_8192), Some((8_192, 8_192)));
        let fallback_called = Arc::new(AtomicBool::new(false));
        let fallback_called_w = fallback_called.clone();
        let started_before = decode_workers_started();
        let t0 = Instant::now();
        let err = decode_qr_image_bytes_with_fallback(
            &jpg_8192,
            DEFAULT_DECODE_BUDGET,
            1_000,
            Some(move |_: &[u8], _: Duration, _: &AtomicBool| {
                fallback_called_w.store(true, Ordering::Release);
                Ok(Vec::new())
            }),
        )
        .expect_err("8192x8192 JPEG must be rejected as DimensionsTooLarge");
        let elapsed_overcap_jpg = t0.elapsed();
        assert_eq!(err, QrImageError::DimensionsTooLarge);
        assert_eq!(
            err.message(),
            "Image is too large (maximum 8192 × 8192 pixels, or 24 MP for JPEG)."
        );
        assert!(!fallback_called.load(Ordering::Acquire));
        assert_eq!(
            decode_workers_started(),
            started_before,
            "over-cap JPEG must be rejected before starting any decode worker"
        );
        assert_eq!(active_decode_workers(), 0);
        assert!(
            elapsed_overcap_jpg < Duration::from_millis(250),
            "over-cap JPEG must reject before decode, took {elapsed_overcap_jpg:?}"
        );
        eprintln!(
            "[worker-exit] over-cap 8192x8192 JPEG ({} bytes): err={err:?}, caller={elapsed_overcap_jpg:?}, workers={}",
            jpg_8192.len(),
            active_decode_workers()
        );

        // Over-cap 8192×8192 JPEG via file path: worker reads file, rejects from header before
        // pixel decoding, and exits cleanly with active_decode_workers() == 0.
        let tmp_dir =
            std::env::temp_dir().join(format!("angelos-qr-overcap-jpg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let jpg_path = tmp_dir.join("overcap8192.jpg");
        std::fs::write(&jpg_path, &jpg_8192).unwrap();
        let t0 = Instant::now();
        let file_err = decode_qr_image_file_with_options(&jpg_path, DEFAULT_DECODE_BUDGET, 1_000)
            .expect_err("8192x8192 JPEG file must be rejected as DimensionsTooLarge");
        let file_elapsed = t0.elapsed();
        let _ = std::fs::remove_dir_all(&tmp_dir);
        assert_eq!(file_err, QrImageError::DimensionsTooLarge);
        assert_eq!(active_decode_workers(), 0);
        assert!(
            file_elapsed < Duration::from_millis(500),
            "over-cap JPEG file must reject before pixel decode, took {file_elapsed:?}"
        );
        eprintln!(
            "[worker-exit] over-cap 8192x8192 JPEG file: err={file_err:?}, caller={file_elapsed:?}, workers={}",
            active_decode_workers()
        );

        // 5000×5000 (25 MP > 24 MP cap, <= 8192 per side) JPEG rejected before decode.
        let jpg_25mp = generate_valid_baseline_jpeg(5_000, 5_000, false);
        let started_before = decode_workers_started();
        let t0 = Instant::now();
        let err_25mp = decode_qr_image_bytes_with_options(&jpg_25mp, DEFAULT_DECODE_BUDGET, 1_000)
            .expect_err("25 MP JPEG must be rejected as DimensionsTooLarge");
        let elapsed_25mp = t0.elapsed();
        assert_eq!(err_25mp, QrImageError::DimensionsTooLarge);
        assert_eq!(decode_workers_started(), started_before);
        assert_eq!(active_decode_workers(), 0);
        assert!(
            elapsed_25mp < Duration::from_millis(250),
            "25 MP JPEG must reject before decode, took {elapsed_25mp:?}"
        );
        eprintln!(
            "[worker-exit] over-cap 5000x5000 (25 MP) JPEG ({} bytes): err={err_25mp:?}, caller={elapsed_25mp:?}, workers={}",
            jpg_25mp.len(),
            active_decode_workers()
        );

        // WebP (valid small, 24 MP, 25 MP, 8192², and Codex's crafted VP8X 1×1 canvas /
        // 5000×5000 inner frame) MUST be rejected instantly as UnsupportedFormat with NO worker
        // started and NO fallback invoked.
        let crafted_vp8l = generate_crafted_vp8x_canvas_mismatch_webp(1, 1, 5_000, 5_000);
        assert_eq!(
            ImageReader::new(Cursor::new(&crafted_vp8l))
                .with_guessed_format()
                .unwrap()
                .into_dimensions()
                .unwrap(),
            (1, 1),
            "sanity: crafted VP8X advertises 1×1 canvas to naive header reader"
        );
        let crafted_vp8 = generate_crafted_vp8x_lossy_mismatch_webp(5_000, 5_000);
        assert_eq!(
            ImageReader::new(Cursor::new(&crafted_vp8))
                .with_guessed_format()
                .unwrap()
                .into_dimensions()
                .unwrap(),
            (1, 1),
            "sanity: crafted lossy VP8X advertises 1×1 canvas to naive header reader"
        );

        for (label, bytes) in [
            ("64x64 WebP", generate_valid_lossless_webp(64, 64)),
            ("6000x4000 (24 MP) WebP", generate_valid_lossless_webp(6_000, 4_000)),
            ("5000x5000 (25 MP) WebP", generate_valid_lossless_webp(5_000, 5_000)),
            ("8192x8192 WebP", generate_valid_lossless_webp(8_192, 8_192)),
            ("crafted VP8X 1x1 + VP8L 5000x5000 WebP", crafted_vp8l),
            ("crafted VP8X 1x1 + VP8 5000x5000 WebP", crafted_vp8),
        ] {
            let started_before = decode_workers_started();
            let fb_called = Arc::new(AtomicBool::new(false));
            let fb_called_w = fb_called.clone();
            let t0 = Instant::now();
            let err_webp = decode_qr_image_bytes_with_fallback(
                &bytes,
                DEFAULT_DECODE_BUDGET,
                1_000,
                Some(move |_: &[u8], _: Duration, _: &AtomicBool| {
                    fb_called_w.store(true, Ordering::Release);
                    Ok(Vec::new())
                }),
            )
            .expect_err("WebP must be rejected as UnsupportedFormat");
            let elapsed_webp = t0.elapsed();
            assert_eq!(err_webp, QrImageError::UnsupportedFormat, "{label}");
            assert_eq!(err_webp.message(), "Use a PNG or JPEG screenshot.", "{label}");
            assert_eq!(
                decode_workers_started(),
                started_before,
                "{label}: must reject before starting any decode worker"
            );
            assert_eq!(active_decode_workers(), 0, "{label}");
            assert!(!has_draining_decode_worker(), "{label}");
            assert!(!fb_called.load(Ordering::Acquire), "{label}");
            assert!(
                elapsed_webp < Duration::from_millis(50),
                "{label}: rejection must be instant, took {elapsed_webp:?}"
            );
            eprintln!(
                "[worker-exit] rejected {label} ({} bytes): err={err_webp:?}, caller={elapsed_webp:?}, workers_started_delta=0",
                bytes.len(),
            );
        }

        // Bound on worker exit after caller returns for max-allowed 24 MP non-cooperative JPEG:
        // in release builds the full 24 MP decode completes inside the 3 s budget (~0.5-1.9 s, 0 ms
        // drain); in unoptimized debug builds (`opt-level = 0`) under shared-host contention, allow
        // 45 s drain while still catching 60 s+ regressions.
        #[cfg(debug_assertions)]
        let drain_bound = Duration::from_secs(45);
        #[cfg(not(debug_assertions))]
        let drain_bound = Duration::from_secs(3);

        // 2. Largest allowed baseline full-IDCT-AC JPEG (6000×4000 = 24,000,000 px =
        //    MAX_NON_COOPERATIVE_IMAGE_PIXELS).
        let jpg_max = generate_valid_baseline_jpeg(6_000, 4_000, true);
        let t0 = Instant::now();
        let res_jpg = decode_qr_image_bytes_with_options(&jpg_max, DEFAULT_DECODE_BUDGET, 1_000);
        let caller_jpg = t0.elapsed();
        let drain_jpg = wait_for_workers_to_drain(drain_bound);
        let total_jpg = t0.elapsed();
        eprintln!(
            "[worker-exit] max-allowed 6000x4000 (24 MP) JPEG full-IDCT-AC ({} bytes): res={res_jpg:?}, caller={caller_jpg:?}, drain_after_return={drain_jpg:?}, total_exit={total_jpg:?}, workers={}",
            jpg_max.len(),
            active_decode_workers()
        );
        assert!(
            matches!(res_jpg, Err(QrImageError::NoQrFound | QrImageError::TimedOut)),
            "unexpected result for valid 24 MP JPEG: {res_jpg:?}"
        );
        assert_eq!(
            active_decode_workers(),
            0,
            "24 MP JPEG worker must exit within {drain_bound:?}; drain={drain_jpg:?}"
        );
        assert!(
            drain_jpg < drain_bound,
            "24 MP JPEG worker drain exceeded {drain_bound:?}: {drain_jpg:?}"
        );

        // 2b. Largest allowed progressive JPEG (SOF2, 6000×4000 = 24 MP, 8 scans incl. refinement).
        let jpg_prog = generate_valid_progressive_jpeg(6_000, 4_000);
        let t0 = Instant::now();
        let res_prog = decode_qr_image_bytes_with_options(&jpg_prog, DEFAULT_DECODE_BUDGET, 1_000);
        let caller_prog = t0.elapsed();
        let drain_prog = wait_for_workers_to_drain(drain_bound);
        let total_prog = t0.elapsed();
        eprintln!(
            "[worker-exit] max-allowed 6000x4000 (24 MP) progressive JPEG ({} bytes): res={res_prog:?}, caller={caller_prog:?}, drain_after_return={drain_prog:?}, total_exit={total_prog:?}, workers={}",
            jpg_prog.len(),
            active_decode_workers()
        );
        assert!(
            matches!(res_prog, Err(QrImageError::NoQrFound | QrImageError::TimedOut)),
            "unexpected result for valid 24 MP progressive JPEG: {res_prog:?}"
        );
        assert_eq!(
            active_decode_workers(),
            0,
            "24 MP progressive JPEG worker must exit within {drain_bound:?}; drain={drain_prog:?}"
        );
        assert!(
            drain_prog < drain_bound,
            "24 MP progressive JPEG worker drain exceeded {drain_bound:?}: {drain_prog:?}"
        );
    }

    #[test]
    fn clipboard_representation_priority_and_tiff_converter_pipeline() {
        let _guard = lock_worker_pool_tests();
        assert_eq!(active_decode_workers(), 0);

        let mut png_bytes = Vec::new();
        DynamicImage::ImageLuma8(GrayImage::from_pixel(16, 16, Luma([240])))
            .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();
        let jpeg_bytes = generate_valid_baseline_jpeg(16, 16, false);
        let webp_bytes = generate_valid_lossless_webp(16, 16);
        let mut tiff_bytes = Vec::new();
        DynamicImage::ImageLuma8(GrayImage::from_pixel(16, 16, Luma([240])))
            .write_to(&mut Cursor::new(&mut tiff_bytes), ImageFormat::Tiff)
            .unwrap();
        assert!(is_tiff_magic(&tiff_bytes));
        let be_tiff = b"MM\x00*\x00\x00\x00\x08".to_vec();
        assert!(is_tiff_magic(&be_tiff));

        // 1. Prefer PNG over JPEG, TIFF, and WebP regardless of pasteboard order.
        assert_eq!(
            select_clipboard_image(&[
                (ClipboardImageKind::Tiff, ClipboardImageBytes::Bytes(&tiff_bytes)),
                (ClipboardImageKind::Jpeg, ClipboardImageBytes::Bytes(&jpeg_bytes)),
                (ClipboardImageKind::Png, ClipboardImageBytes::Bytes(&png_bytes)),
            ]),
            ClipboardImagePick::Allowed {
                format: AllowedQrImageFormat::Png,
                bytes: png_bytes.clone(),
            }
        );
        assert_eq!(
            select_clipboard_image(&[
                (ClipboardImageKind::OtherUnsupported, ClipboardImageBytes::Bytes(&webp_bytes)),
                (ClipboardImageKind::Png, ClipboardImageBytes::Bytes(&png_bytes)),
            ]),
            ClipboardImagePick::Allowed {
                format: AllowedQrImageFormat::Png,
                bytes: png_bytes.clone(),
            }
        );

        // 2. Prefer JPEG when PNG is absent (or mislabelled with non-PNG bytes).
        assert_eq!(
            select_clipboard_image(&[
                (ClipboardImageKind::Tiff, ClipboardImageBytes::Bytes(&tiff_bytes)),
                (ClipboardImageKind::Jpeg, ClipboardImageBytes::Bytes(&jpeg_bytes)),
            ]),
            ClipboardImagePick::Allowed {
                format: AllowedQrImageFormat::Jpeg,
                bytes: jpeg_bytes.clone(),
            }
        );
        assert_eq!(
            select_clipboard_image(&[
                (ClipboardImageKind::Png, ClipboardImageBytes::Bytes(&webp_bytes)),
                (ClipboardImageKind::Jpeg, ClipboardImageBytes::Bytes(&jpeg_bytes)),
            ]),
            ClipboardImagePick::Allowed {
                format: AllowedQrImageFormat::Jpeg,
                bytes: jpeg_bytes.clone(),
            }
        );

        // 3. Only TIFF available -> TiffOnly (little-endian or big-endian magic).
        assert_eq!(
            select_clipboard_image(&[(
                ClipboardImageKind::Tiff,
                ClipboardImageBytes::Bytes(&tiff_bytes),
            )]),
            ClipboardImagePick::TiffOnly(tiff_bytes.clone())
        );
        assert_eq!(
            select_clipboard_image(&[(
                ClipboardImageKind::Tiff,
                ClipboardImageBytes::Bytes(&be_tiff),
            )]),
            ClipboardImagePick::TiffOnly(be_tiff)
        );

        // 4. Disallowed format alone or alongside TIFF without PNG/JPEG -> Unsupported.
        assert_eq!(
            select_clipboard_image(&[(
                ClipboardImageKind::OtherUnsupported,
                ClipboardImageBytes::Bytes(&webp_bytes),
            )]),
            ClipboardImagePick::Unsupported
        );
        assert_eq!(
            select_clipboard_image(&[
                (ClipboardImageKind::OtherUnsupported, ClipboardImageBytes::Bytes(&webp_bytes)),
                (ClipboardImageKind::Tiff, ClipboardImageBytes::Bytes(&tiff_bytes)),
            ]),
            ClipboardImagePick::Unsupported
        );
        // Mislabelled TIFF containing WebP bytes -> Unsupported.
        assert_eq!(
            select_clipboard_image(&[(
                ClipboardImageKind::Tiff,
                ClipboardImageBytes::Bytes(&webp_bytes),
            )]),
            ClipboardImagePick::Unsupported
        );
        // Oversized eligible entries -> TooLarge; empty list -> None.
        assert_eq!(
            select_clipboard_image(&[(ClipboardImageKind::Png, ClipboardImageBytes::TooLarge)]),
            ClipboardImagePick::TooLarge
        );
        assert_eq!(
            select_clipboard_image(&[(ClipboardImageKind::Tiff, ClipboardImageBytes::TooLarge)]),
            ClipboardImagePick::TooLarge
        );
        assert_eq!(select_clipboard_image(&[]), ClipboardImagePick::None);

        // 5. Clipboard TIFF converter pipeline:
        //    - Non-TIFF bytes rejected immediately with zero workers started.
        let before = decode_workers_started();
        let conv_called = Arc::new(AtomicBool::new(false));
        let conv_called_w = conv_called.clone();
        let err = decode_qr_clipboard_tiff_cancellable(
            &webp_bytes,
            DEFAULT_DECODE_BUDGET,
            1_000,
            Arc::new(AtomicBool::new(false)),
            move |_, _, _| {
                conv_called_w.store(true, Ordering::Release);
                Ok(Vec::new())
            },
            None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
        )
        .expect_err("non-TIFF bytes must be rejected");
        assert_eq!(err, QrImageError::UnsupportedFormat);
        assert_eq!(decode_workers_started(), before);
        assert!(!conv_called.load(Ordering::Acquire));

        //    - Converter error (e.g. TIFF properties over cap) propagates without calling fallback.
        let fb_called = Arc::new(AtomicBool::new(false));
        let fb_called_w = fb_called.clone();
        let err = decode_qr_clipboard_tiff_cancellable(
            &tiff_bytes,
            DEFAULT_DECODE_BUDGET,
            1_000,
            Arc::new(AtomicBool::new(false)),
            |_, _, _| Err(QrImageError::DimensionsTooLarge),
            Some(move |_: &[u8], _: Duration, _: &AtomicBool| {
                fb_called_w.store(true, Ordering::Release);
                Ok(Vec::new())
            }),
        )
        .expect_err("over-cap TIFF must propagate DimensionsTooLarge");
        assert_eq!(err, QrImageError::DimensionsTooLarge);
        assert!(!fb_called.load(Ordering::Acquire));
        assert_eq!(active_decode_workers(), 0);

        //    - Converter returning non-PNG bytes is rejected as UnsupportedFormat.
        let bad_out = webp_bytes.clone();
        let err = decode_qr_clipboard_tiff_cancellable(
            &tiff_bytes,
            DEFAULT_DECODE_BUDGET,
            1_000,
            Arc::new(AtomicBool::new(false)),
            move |_, _, _| Ok(bad_out),
            None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
        )
        .expect_err("non-PNG converter output must fail closed");
        assert_eq!(err, QrImageError::UnsupportedFormat);
        assert_eq!(active_decode_workers(), 0);

        //    - Converter returning valid PNG executes inside bounded worker and reaches pipeline.
        let saw_slot = Arc::new(AtomicBool::new(false));
        let saw_slot_w = saw_slot.clone();
        let ok_png = png_bytes.clone();
        let err = decode_qr_clipboard_tiff_cancellable(
            &tiff_bytes,
            DEFAULT_DECODE_BUDGET,
            1_000,
            Arc::new(AtomicBool::new(false)),
            move |_, _, _| {
                saw_slot_w.store(active_decode_workers() >= 1, Ordering::Release);
                Ok(ok_png)
            },
            None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
        )
        .expect_err("blank converted PNG should reach rqrr and return NoQrFound");
        assert_eq!(err, QrImageError::NoQrFound);
        assert!(saw_slot.load(Ordering::Acquire));
        assert_eq!(active_decode_workers(), 0);

        // 6. Corrupt PNG/JPEG (valid magic, broken payload) returns DecodeFailed without fallback.
        for (label, corrupt) in [
            ("corrupt PNG", b"\x89PNG\r\n\x1a\nnot-a-valid-png".as_slice()),
            ("corrupt JPEG", b"\xFF\xD8\xFF\xE0not-a-valid-jpeg".as_slice()),
        ] {
            let fb_called = Arc::new(AtomicBool::new(false));
            let fb_called_w = fb_called.clone();
            let err = decode_qr_image_bytes_with_fallback(
                corrupt,
                DEFAULT_DECODE_BUDGET,
                1_000,
                Some(move |_: &[u8], _: Duration, _: &AtomicBool| {
                    fb_called_w.store(true, Ordering::Release);
                    Ok(Vec::new())
                }),
            )
            .expect_err("corrupt PNG/JPEG must return DecodeFailed");
            assert_eq!(err, QrImageError::DecodeFailed, "{label}");
            assert_eq!(
                err.message(),
                "Could not open this image. Use a PNG or JPEG screenshot.",
                "{label}"
            );
            assert!(!fb_called.load(Ordering::Acquire), "{label}: fallback must not run on corrupt stream");
            assert_eq!(active_decode_workers(), 0, "{label}");
        }
    }

    fn crc32_ieee(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0xEDB8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }

    /// Build a valid RFC 1950 + RFC 1951 dynamic-Huffman zlib stream that decompresses to
    /// `uncompressed_len` zero bytes (~305 KiB for 300 MiB) in < 1 ms without allocating the
    /// uncompressed buffer.
    fn build_zero_zlib_stream(uncompressed_len: usize) -> Vec<u8> {
        struct BitWriter {
            out: Vec<u8>,
            bitbuf: u64,
            nbits: u32,
        }
        impl BitWriter {
            fn put(&mut self, val: u64, bits: u32) {
                self.bitbuf |= val << self.nbits;
                self.nbits += bits;
                while self.nbits >= 8 {
                    self.out.push((self.bitbuf & 0xFF) as u8);
                    self.bitbuf >>= 8;
                    self.nbits -= 8;
                }
            }
            fn put_zero_bits(&mut self, mut count: usize) {
                if self.nbits > 0 {
                    let pad = (8 - self.nbits as usize).min(count);
                    self.nbits += pad as u32;
                    count -= pad;
                    if self.nbits == 8 {
                        self.out.push((self.bitbuf & 0xFF) as u8);
                        self.bitbuf = 0;
                        self.nbits = 0;
                    }
                }
                self.out.resize(self.out.len() + count / 8, 0u8);
                self.nbits += (count % 8) as u32;
            }
            fn flush(&mut self) {
                if self.nbits > 0 {
                    self.out.push((self.bitbuf & 0xFF) as u8);
                    self.bitbuf = 0;
                    self.nbits = 0;
                }
            }
        }

        assert!(uncompressed_len >= 1);
        let mut out = Vec::with_capacity(uncompressed_len / 1_024 + 128);
        out.extend_from_slice(&[0x78, 0xDA]);
        let mut bw = BitWriter {
            out,
            bitbuf: 0,
            nbits: 0,
        };

        // BFINAL=1, BTYPE=10 (dynamic Huffman)
        bw.put(1, 1);
        bw.put(2, 2);
        bw.put(286 - 257, 5); // HLIT = 29
        bw.put(0, 5); // HDIST = 0 (1 distance symbol)
        bw.put(18 - 4, 4); // HCLEN = 14 (18 code-length entries)
        // Code-length alphabet order: 16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1
        // Assign: sym 18 -> len 1 (code 0), sym 1 -> len 2 (10 -> 0b01), sym 2 -> len 2 (11 -> 0b11).
        for l in [0u64, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 2] {
            bw.put(l, 3);
        }
        // Lit/len lengths (286) + dist lengths (1):
        // sym 0 -> len 2, sym 1..=255 -> 255 zeros (138 + 117), sym 256 -> len 2,
        // sym 257..=284 -> 28 zeros, sym 285 -> len 1, dist 0 -> len 1.
        bw.put(0b11, 2); // len 2 (sym 0)
        bw.put(0, 1);
        bw.put(138 - 11, 7);
        bw.put(0, 1);
        bw.put(117 - 11, 7);
        bw.put(0b11, 2); // len 2 (sym 256 = EOB)
        bw.put(0, 1);
        bw.put(28 - 11, 7);
        bw.put(0b01, 2); // len 1 (sym 285 = match length 258)
        bw.put(0b01, 2); // len 1 (dist 0 = distance 1)

        // Data: literal 0x00 (sym 0 = 0b01), then `repeats` pairs of (sym 285 = 0, dist 0 = 0).
        bw.put(0b01, 2);
        let rem = uncompressed_len - 1;
        let repeats = rem / 258;
        let tail = rem % 258;
        bw.put_zero_bits(repeats * 2);
        for _ in 0..tail {
            bw.put(0b01, 2);
        }
        bw.put(0b11, 2); // EOB (sym 256)
        bw.flush();
        // Adler-32 of `uncompressed_len` zero bytes: s1 = 1, s2 = uncompressed_len % 65521.
        let adler32 = (((uncompressed_len % 65_521) as u32) << 16) | 1;
        bw.out.extend_from_slice(&adler32.to_be_bytes());
        bw.out
    }

    fn inject_png_chunk_after_ihdr(png_bytes: &[u8], chunk_type: [u8; 4], payload: &[u8]) -> Vec<u8> {
        // PNG signature (8) + IHDR chunk (4 len + 4 type + 13 data + 4 crc = 25) = 33 bytes.
        assert!(png_bytes.len() >= 33 && &png_bytes[12..16] == b"IHDR");
        let mut out = Vec::with_capacity(png_bytes.len() + 12 + payload.len());
        out.extend_from_slice(&png_bytes[..33]);
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&chunk_type);
        out.extend_from_slice(payload);
        let mut crc_input = Vec::with_capacity(4 + payload.len());
        crc_input.extend_from_slice(&chunk_type);
        crc_input.extend_from_slice(payload);
        out.extend_from_slice(&crc32_ieee(&crc_input).to_be_bytes());
        out.extend_from_slice(&png_bytes[33..]);
        out
    }

    fn build_1x1_rgb_png_with_300mib_chunk(chunk_type: [u8; 4]) -> Vec<u8> {
        let mut base = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_pixel(1, 1, Rgb([240, 240, 240])))
            .write_to(&mut Cursor::new(&mut base), ImageFormat::Png)
            .unwrap();
        let zstream = build_zero_zlib_stream(300 * 1024 * 1024);
        let mut payload = Vec::with_capacity(zstream.len() + 16);
        match &chunk_type {
            b"iCCP" => {
                payload.extend_from_slice(b"profile\0\x00");
                payload.extend_from_slice(&zstream);
            }
            b"zTXt" => {
                payload.extend_from_slice(b"Comment\0\x00");
                payload.extend_from_slice(&zstream);
            }
            b"iTXt" => {
                // keyword\0 compression_flag=1 compression_method=0 lang\0 translated\0 zdata
                payload.extend_from_slice(b"Comment\0\x01\x00\0\0");
                payload.extend_from_slice(&zstream);
            }
            other => panic!("unsupported chunk type {other:?}"),
        }
        inject_png_chunk_after_ihdr(&base, chunk_type, &payload)
    }

    #[test]
    fn png_300mib_iccp_and_text_bombs_do_zero_preflight_work_and_finish_within_budget() {
        let _guard = lock_worker_pool_tests();
        assert_eq!(active_decode_workers(), 0);

        // 1. Codex P1 regression: 305 KB PNG with a 300 MiB iCCP chunk.
        let iccp_bomb = build_1x1_rgb_png_with_300mib_chunk(*b"iCCP");
        assert!(
            (300_000..=320_000).contains(&iccp_bomb.len()),
            "expected ~305 KB compressed 300 MiB iCCP PNG, got {} bytes",
            iccp_bomb.len()
        );

        // Fixed-size IHDR preflight parses width/height in O(1) without touching iCCP.
        let t0 = Instant::now();
        assert_eq!(parse_png_ihdr_dimensions(&iccp_bomb), Some((1, 1)));
        assert!(t0.elapsed() < Duration::from_millis(5));

        // Pre-cancelled call must do zero work outside the worker slot and start zero workers.
        let before = decode_workers_started();
        let t0 = Instant::now();
        let err = decode_qr_image_bytes_cancellable(
            &iccp_bomb,
            Duration::from_secs(3),
            1_000,
            Arc::new(AtomicBool::new(true)),
            None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
        )
        .expect_err("pre-cancelled call must return TimedOut");
        assert_eq!(err, QrImageError::TimedOut);
        assert_eq!(decode_workers_started(), before);
        assert!(t0.elapsed() < Duration::from_millis(20));

        // Over-cap IHDR (16384x16384) + 300 MiB iCCP bomb must be rejected in preflight with
        // ZERO workers started and ZERO iCCP decompression.
        let mut overcap_iccp = iccp_bomb.clone();
        overcap_iccp[16..20].copy_from_slice(&16_384u32.to_be_bytes());
        overcap_iccp[20..24].copy_from_slice(&16_384u32.to_be_bytes());
        let crc = crc32_ieee(&overcap_iccp[12..29]);
        overcap_iccp[29..33].copy_from_slice(&crc.to_be_bytes());
        let before = decode_workers_started();
        let t0 = Instant::now();
        let err = decode_qr_image_bytes_with_options(&overcap_iccp, Duration::from_secs(3), 1_000)
            .expect_err("over-cap PNG with 300 MiB iCCP must reject in preflight");
        assert_eq!(err, QrImageError::DimensionsTooLarge);
        assert_eq!(decode_workers_started(), before);
        assert!(t0.elapsed() < Duration::from_millis(20));

        // Codex's exact probe scenario: 305 KB -> 300 MiB iCCP PNG with 100 ms cancellation /
        // tight budget must finish well inside budget (not 2.7 s!) because iCCP is skipped
        // inside the worker slot. Also verify zTXt and iTXt 300 MiB bombs.
        for (label, bomb) in [
            ("300 MiB iCCP PNG", iccp_bomb),
            ("300 MiB zTXt PNG", build_1x1_rgb_png_with_300mib_chunk(*b"zTXt")),
            ("300 MiB iTXt PNG", build_1x1_rgb_png_with_300mib_chunk(*b"iTXt")),
        ] {
            let cancel = Arc::new(AtomicBool::new(false));
            let t0 = Instant::now();
            let res = decode_qr_image_bytes_cancellable(
                &bomb,
                Duration::from_millis(100),
                1_000,
                cancel,
                None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
            );
            let elapsed = t0.elapsed();
            assert_eq!(res.unwrap_err(), QrImageError::NoQrFound, "{label}");
            assert!(
                elapsed < Duration::from_millis(100),
                "{label} must skip ancillary metadata and finish within 100 ms budget, took {elapsed:?}"
            );
            assert_eq!(active_decode_workers(), 0, "{label}");
            eprintln!("[png-bomb] {label} ({} bytes): finished in {elapsed:?}", bomb.len());
        }

        // 2. Verify `png::Limits` (`MAX_PNG_INTERNAL_LIMIT_BYTES`) itself caps non-skipped
        //    ancillary chunks (`eXIf`) inside the worker slot with a clear metadata error
        //    (not a misleading "dimensions too large" message, Claude 4).
        let mut base = Vec::new();
        DynamicImage::ImageLuma8(GrayImage::from_pixel(4, 4, Luma([240])))
            .write_to(&mut Cursor::new(&mut base), ImageFormat::Png)
            .unwrap();
        let big_exif = vec![0u8; MAX_PNG_INTERNAL_LIMIT_BYTES + 1024 * 1024];
        let exif_png = inject_png_chunk_after_ihdr(&base, *b"eXIf", &big_exif);
        assert!(exif_png.len() <= MAX_IMAGE_BYTES);
        let err = decode_qr_image_bytes_with_options(&exif_png, Duration::from_secs(3), 1_000)
            .expect_err("oversized eXIf chunk must trip png::Limits");
        assert_eq!(err, QrImageError::MetadataTooLarge);
        assert!(
            err.message().contains("metadata") && !err.message().contains("pixels"),
            "oversized eXIf must report metadata error, got: {}",
            err.message()
        );
        assert_eq!(active_decode_workers(), 0);

        // 3. Verify Adam7 interlaced PNG and 16-bit RGBA PNG decode cleanly under `png::Decoder`.
        // For a 1×1 PNG, Adam7 has only pass 1 (1 pixel, passes 2..7 empty), so setting the IHDR
        // interlace byte to 1 with a valid CRC-32 exercises the `interlaced` decode path.
        let mut interlaced = Vec::new();
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(1, 1, Rgba([240, 240, 240, 255])))
            .write_to(&mut Cursor::new(&mut interlaced), ImageFormat::Png)
            .unwrap();
        interlaced[28] = 1; // Adam7 interlace method
        let crc = crc32_ieee(&interlaced[12..29]);
        interlaced[29..33].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(
            decode_qr_image_bytes_with_options(&interlaced, Duration::from_secs(3), 1_000)
                .unwrap_err(),
            QrImageError::NoQrFound
        );
        let mut rgba16 = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut rgba16, 8, 8);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Sixteen);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&vec![0xF0u8; 8 * 8 * 8]).unwrap();
        }
        assert_eq!(
            decode_qr_image_bytes_with_options(&rgba16, Duration::from_secs(3), 1_000).unwrap_err(),
            QrImageError::NoQrFound
        );
        assert_eq!(active_decode_workers(), 0);
    }

    #[test]
    fn bounded_pasteboard_reader_checks_length_and_magic_before_copy_and_decides_in_one_sequence() {
        use std::collections::HashMap;
        use std::sync::atomic::AtomicUsize;

        struct MockItem {
            declared_len: usize,
            bytes: Vec<u8>,
        }

        struct MockPasteboard {
            items: HashMap<&'static str, MockItem>,
            filenames: Vec<PathBuf>,
            text: Option<(usize, String)>,
            text_read_calls: AtomicUsize,
            byte_len_calls: AtomicUsize,
            read_header_calls: AtomicUsize,
            copy_bytes_calls: AtomicUsize,
            copied_utis: Mutex<Vec<String>>,
        }

        impl MockPasteboard {
            fn new(entries: Vec<(&'static str, usize, Vec<u8>)>) -> Self {
                let mut items = HashMap::new();
                for (uti, declared_len, bytes) in entries {
                    items.insert(uti, MockItem { declared_len, bytes });
                }
                Self {
                    items,
                    filenames: Vec::new(),
                    text: None,
                    text_read_calls: AtomicUsize::new(0),
                    byte_len_calls: AtomicUsize::new(0),
                    read_header_calls: AtomicUsize::new(0),
                    copy_bytes_calls: AtomicUsize::new(0),
                    copied_utis: Mutex::new(Vec::new()),
                }
            }

            fn with_filenames(mut self, paths: Vec<PathBuf>) -> Self {
                self.filenames = paths;
                self
            }

            fn with_text(mut self, declared_len: usize, text: impl Into<String>) -> Self {
                self.text = Some((declared_len, text.into()));
                self
            }
        }

        impl BoundedPasteboardSource for MockPasteboard {
            fn has_type(&self, uti: &str) -> bool {
                self.items.contains_key(uti)
            }

            fn read_filenames(&self) -> Vec<PathBuf> {
                self.filenames.clone()
            }

            fn read_text_bounded(&self, max_bytes: usize) -> BoundedPasteboardText {
                self.text_read_calls.fetch_add(1, Ordering::SeqCst);
                let Some((declared_len, text)) = self.text.as_ref() else {
                    return BoundedPasteboardText::None;
                };
                if *declared_len > max_bytes || text.len() > max_bytes {
                    return BoundedPasteboardText::TooLarge;
                }
                BoundedPasteboardText::Text(text.clone())
            }

            fn byte_len(&self, uti: &str) -> Option<usize> {
                self.byte_len_calls.fetch_add(1, Ordering::SeqCst);
                self.items.get(uti).map(|i| i.declared_len)
            }

            fn read_header(&self, uti: &str, buf: &mut [u8; 8]) -> usize {
                self.read_header_calls.fetch_add(1, Ordering::SeqCst);
                let Some(item) = self.items.get(uti) else {
                    return 0;
                };
                let n = item.bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&item.bytes[..n]);
                n
            }

            fn copy_bytes(&self, uti: &str) -> Option<Vec<u8>> {
                self.copy_bytes_calls.fetch_add(1, Ordering::SeqCst);
                self.copied_utis
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(uti.to_owned());
                self.items.get(uti).map(|i| i.bytes.clone())
            }
        }

        let valid_png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        let valid_jpeg = b"\xFF\xD8\xFF\xE0\x00\x10JFIF".to_vec();
        let valid_tiff = b"II*\x00\x08\x00\x00\x00".to_vec();
        let webp_header = b"RIFF\x24\x00\x00\x00WEBP".to_vec();
        const HUNDRED_MIB: usize = 100 * 1024 * 1024;

        // 1. Oversized 100 MiB PNG / JPEG / TIFF rejected from length() with ZERO header reads
        //    and ZERO Vec copies!
        for uti in ["public.png", "public.jpeg", "public.tiff"] {
            let pb = MockPasteboard::new(vec![(uti, HUNDRED_MIB, Vec::new())]);
            assert_eq!(read_bounded_pasteboard_image(&pb), ClipboardImagePick::TooLarge, "{uti}");
            assert_eq!(pb.byte_len_calls.load(Ordering::SeqCst), 1, "{uti}");
            assert_eq!(pb.read_header_calls.load(Ordering::SeqCst), 0, "{uti}");
            assert_eq!(pb.copy_bytes_calls.load(Ordering::SeqCst), 0, "{uti}");
        }

        // 2. Disallowed image UTIs (WebP, HEIC, GIF, etc.) rejected strictly from available types
        //    with ZERO byte_len, ZERO read_header, and ZERO copy_bytes calls!
        for uti in ["org.webmproject.webp", "public.heic", "com.compuserve.gif", "public.svg-image"]
        {
            let pb = MockPasteboard::new(vec![(uti, HUNDRED_MIB, Vec::new())]);
            assert_eq!(
                read_bounded_pasteboard_image(&pb),
                ClipboardImagePick::Unsupported,
                "{uti}"
            );
            assert_eq!(pb.byte_len_calls.load(Ordering::SeqCst), 0, "{uti}");
            assert_eq!(pb.read_header_calls.load(Ordering::SeqCst), 0, "{uti}");
            assert_eq!(pb.copy_bytes_calls.load(Ordering::SeqCst), 0, "{uti}");
        }

        // 3. Mislabelled 10 MiB `public.png` carrying WebP bytes rejected from 8-byte header
        //    with ZERO full Vec copy!
        let pb = MockPasteboard::new(vec![("public.png", 10 * 1024 * 1024, webp_header.clone())]);
        assert_eq!(read_bounded_pasteboard_image(&pb), ClipboardImagePick::Unsupported);
        assert_eq!(pb.byte_len_calls.load(Ordering::SeqCst), 1);
        assert_eq!(pb.read_header_calls.load(Ordering::SeqCst), 1);
        assert_eq!(pb.copy_bytes_calls.load(Ordering::SeqCst), 0);

        // 4. Valid PNG alongside 100 MiB TIFF: copies ONLY PNG, never touches TIFF!
        let pb = MockPasteboard::new(vec![
            ("public.png", valid_png.len(), valid_png.clone()),
            ("public.tiff", HUNDRED_MIB, Vec::new()),
        ]);
        assert_eq!(
            read_bounded_pasteboard_image(&pb),
            ClipboardImagePick::Allowed {
                format: AllowedQrImageFormat::Png,
                bytes: valid_png.clone(),
            }
        );
        assert_eq!(pb.copy_bytes_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            *pb.copied_utis.lock().unwrap_or_else(PoisonError::into_inner),
            vec!["public.png".to_owned()]
        );

        // 5. Valid JPEG alongside 100 MiB TIFF: copies ONLY JPEG.
        let pb = MockPasteboard::new(vec![
            ("public.jpeg", valid_jpeg.len(), valid_jpeg.clone()),
            ("public.tiff", HUNDRED_MIB, Vec::new()),
        ]);
        assert_eq!(
            read_bounded_pasteboard_image(&pb),
            ClipboardImagePick::Allowed {
                format: AllowedQrImageFormat::Jpeg,
                bytes: valid_jpeg,
            }
        );
        assert_eq!(pb.copy_bytes_calls.load(Ordering::SeqCst), 1);

        // 6. Valid TIFF-only under cap: checks length + 8-byte header, then copies once.
        let pb = MockPasteboard::new(vec![("public.tiff", valid_tiff.len(), valid_tiff.clone())]);
        assert_eq!(
            read_bounded_pasteboard_image(&pb),
            ClipboardImagePick::TiffOnly(valid_tiff)
        );
        assert_eq!(pb.byte_len_calls.load(Ordering::SeqCst), 1);
        assert_eq!(pb.read_header_calls.load(Ordering::SeqCst), 1);
        assert_eq!(pb.copy_bytes_calls.load(Ordering::SeqCst), 1);

        // 7. Finder file copy (`NSFilenamesPboardType` + 100 MiB TIFF icon) returns Files in one
        //    sequence with ZERO text fetches and ZERO image data fetches/copies.
        let pb = MockPasteboard::new(vec![
            ("NSFilenamesPboardType", 64, Vec::new()),
            ("public.tiff", HUNDRED_MIB, Vec::new()),
        ])
        .with_filenames(vec![PathBuf::from("/tmp/qr.png")])
        .with_text(6, "qr.png");
        assert_eq!(read_bounded_pasteboard_image(&pb), ClipboardImagePick::None);
        assert_eq!(
            read_p2p_pasteboard_from_source(&pb, MAX_CLIPBOARD_TEXT_BYTES, 1_000),
            P2pPasteboardPayload::Files(vec![PathBuf::from("/tmp/qr.png")])
        );
        assert_eq!(pb.text_read_calls.load(Ordering::SeqCst), 0);
        assert_eq!(pb.byte_len_calls.load(Ordering::SeqCst), 0);
        assert_eq!(pb.copy_bytes_calls.load(Ordering::SeqCst), 0);

        // 8. Single-sequence text vs image routing (Codex P2):
        //    - Pure non-Hermes text returns Text with ZERO image data fetches.
        let pb = MockPasteboard::new(Vec::new()).with_text(11, "  hello!  ");
        assert_eq!(
            read_p2p_pasteboard_from_source(&pb, MAX_CLIPBOARD_TEXT_BYTES, 1_000),
            P2pPasteboardPayload::Text("hello!".to_owned())
        );
        assert_eq!(pb.text_read_calls.load(Ordering::SeqCst), 1);
        assert_eq!(pb.byte_len_calls.load(Ordering::SeqCst), 0);
        assert_eq!(pb.copy_bytes_calls.load(Ordering::SeqCst), 0);

        //    - Non-Hermes text alongside valid PNG returns the PNG (e.g. "Copy Image" from a
        //      browser that also populates alt text / URL).
        let pb = MockPasteboard::new(vec![("public.png", valid_png.len(), valid_png.clone())])
            .with_text(24, "https://example.com/qr");
        assert_eq!(
            read_p2p_pasteboard_from_source(&pb, MAX_CLIPBOARD_TEXT_BYTES, 1_000),
            P2pPasteboardPayload::Image(ClipboardImagePick::Allowed {
                format: AllowedQrImageFormat::Png,
                bytes: valid_png.clone(),
            })
        );
        assert_eq!(pb.text_read_calls.load(Ordering::SeqCst), 1);
        assert_eq!(pb.copy_bytes_calls.load(Ordering::SeqCst), 1);

        //    - Oversized text (> 256 KiB) alone returns TextTooLarge with ZERO image reads.
        let pb = MockPasteboard::new(Vec::new())
            .with_text(MAX_CLIPBOARD_TEXT_BYTES + 1, String::new());
        assert_eq!(
            read_p2p_pasteboard_from_source(&pb, MAX_CLIPBOARD_TEXT_BYTES, 1_000),
            P2pPasteboardPayload::TextTooLarge
        );
        assert_eq!(pb.byte_len_calls.load(Ordering::SeqCst), 0);

        //    - Valid Hermes invite text alongside a 100 MiB PNG returns Text immediately without
        //      touching the PNG at all, and its Debug representation redacts the secret.
        let (_, invite_code) = hermes_core::p2p::invite::encode_invite_code(
            &"ab".repeat(32),
            &[7u8; 32],
            4_000_000_000,
            Some("Lab"),
            None,
        )
        .unwrap();
        let pb = MockPasteboard::new(vec![("public.png", HUNDRED_MIB, Vec::new())])
            .with_text(invite_code.len() + 2, format!(" {invite_code} "));
        let payload = read_p2p_pasteboard_from_source(&pb, MAX_CLIPBOARD_TEXT_BYTES, 1_000);
        assert_eq!(payload, P2pPasteboardPayload::Text(invite_code.clone()));
        assert_eq!(pb.byte_len_calls.load(Ordering::SeqCst), 0);
        assert_eq!(pb.copy_bytes_calls.load(Ordering::SeqCst), 0);
        let dbg = format!("{payload:?}");
        assert!(
            !dbg.contains(&invite_code),
            "P2pPasteboardPayload Debug must redact invite secrets: {dbg}"
        );
        let text_dbg = format!("{:?}", BoundedPasteboardText::Text(invite_code.clone()));
        assert!(
            !text_dbg.contains(&invite_code),
            "BoundedPasteboardText Debug must redact invite secrets: {text_dbg}"
        );

        //    - Empty pasteboard returns Empty.
        let pb = MockPasteboard::new(Vec::new());
        assert_eq!(
            read_p2p_pasteboard_from_source(&pb, MAX_CLIPBOARD_TEXT_BYTES, 1_000),
            P2pPasteboardPayload::Empty
        );
    }

    #[test]
    fn replacing_active_decode_cancels_first_and_excludes_own_slot_from_drain_gate() {
        let _guard = lock_worker_pool_tests();
        assert_eq!(active_decode_workers(), 0);
        assert!(!has_draining_decode_worker());

        let mut blank_png = Vec::new();
        DynamicImage::ImageLuma8(GrayImage::from_pixel(32, 32, Luma([240])))
            .write_to(&mut Cursor::new(&mut blank_png), ImageFormat::Png)
            .unwrap();
        let blank_for_first = blank_png.clone();

        let entered = Arc::new(AtomicBool::new(false));
        let entered_w = entered.clone();
        let release_first = Arc::new(AtomicBool::new(false));
        let release_first_w = release_first.clone();
        let cancel_first = Arc::new(AtomicBool::new(false));
        let cancel_first_for_thread = cancel_first.clone();

        // Start import #1 (simulates an active decode in a non-cooperative phase such as JPEG or
        // Vision fallback that takes a moment to unwind after cancellation).
        let first_handle = thread::spawn(move || {
            decode_qr_image_bytes_cancellable(
                &blank_for_first,
                Duration::from_secs(5),
                1_000,
                cancel_first_for_thread,
                Some(move |_: &[u8], _: Duration, _: &AtomicBool| {
                    entered_w.store(true, Ordering::Release);
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while !release_first_w.load(Ordering::Acquire) && Instant::now() < deadline {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Ok(Vec::new())
                }),
            )
        });

        let wait_start = Instant::now();
        while !entered.load(Ordering::Acquire) && wait_start.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(entered.load(Ordering::Acquire), "import #1 must enter worker");
        assert_eq!(active_decode_workers(), 1);

        // User initiates a replace on the same form:
        // 1. Cancel active import #1 BEFORE checking the drain gate.
        cancel_first.store(true, Ordering::Release);
        // Wait for import #1's caller loop to mark its slot draining and return TimedOut while
        // Worker #1 is STILL blocked inside the worker slot.
        let first_res = first_handle.join().expect("import #1 thread");
        assert_eq!(first_res.unwrap_err(), QrImageError::TimedOut);
        assert_eq!(active_decode_workers(), 1);

        // Without exclusion, the global drain gate IS tripped by Worker #1.
        assert!(has_draining_decode_worker());
        // Excluding the form's own replaced cancel token sees NO *other* draining worker!
        assert!(!has_draining_decode_worker_excluding(Some(&cancel_first)));

        // 2. Replacement import #2 (same form replacing `cancel_first`) MUST succeed immediately
        //    instead of hitting `PreviousDecodeStillFinishing` because of its own cancellation.
        let cancel_second = Arc::new(AtomicBool::new(false));
        let replace_res = decode_qr_image_bytes_replacing(
            &blank_png,
            Duration::from_secs(3),
            1_000,
            cancel_second,
            Some(cancel_first.clone()),
            None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
        );
        assert_eq!(
            replace_res.unwrap_err(),
            QrImageError::NoQrFound,
            "user-initiated replace must decode cleanly rather than failing with PreviousDecodeStillFinishing"
        );

        // 3. While Worker #1 is STILL draining, any UNRELATED import (not replacing `cancel_first`,
        //    or replacing a different token) MUST still hit `PreviousDecodeStillFinishing` so
        //    workers cannot pile up!
        let unrelated_err = decode_qr_image_bytes_replacing(
            &blank_png,
            Duration::from_secs(3),
            1_000,
            Arc::new(AtomicBool::new(false)),
            None,
            None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
        )
        .expect_err("unrelated import during drain must still be gated");
        assert_eq!(unrelated_err, QrImageError::PreviousDecodeStillFinishing);

        let wrong_token = Arc::new(AtomicBool::new(true));
        let wrong_replace_err = decode_qr_image_bytes_replacing(
            &blank_png,
            Duration::from_secs(3),
            1_000,
            Arc::new(AtomicBool::new(false)),
            Some(wrong_token),
            None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
        )
        .expect_err("replace excluding a different token must still see Worker #1 draining");
        assert_eq!(wrong_replace_err, QrImageError::PreviousDecodeStillFinishing);

        // Release Worker #1 and verify clean pool drain.
        release_first.store(true, Ordering::Release);
        wait_for_workers_to_drain(Duration::from_secs(1));
        assert_eq!(active_decode_workers(), 0);
        assert!(!has_draining_decode_worker());
    }
}
