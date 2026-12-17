//! Native P2P (N1–N10): pair with the code `hermes-p2p [--instance NAME] invite` prints, then reach the
//! gateway over HyperDHT without Tailscale, a VPN or an open port. The worklet runs as a child
//! process (`transport`), device keys stay in the Keychain (`keychain`), sleep, wake and network
//! changes reach it (`lifecycle`, `system`), and `pairing` holds what Settings says about it.
//!
//! `transport`, `pairing` and `lifecycle` use neither GPUI nor AppKit: `portable/` tests them.

pub mod camera;
pub mod camera_state;
pub mod keychain;
pub mod keychain_policy;
pub mod lifecycle;
pub mod pair_link_queue;
pub mod pairing;
#[cfg(target_os = "macos")]
pub mod pasteboard;
pub mod qr_image;
pub mod system;
pub mod transport;
#[cfg(target_os = "macos")]
pub mod vision;

use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool},
    time::{SystemTime, UNIX_EPOCH},
};

use hermes_core::{HermesClient, MultiGatewayManager, error::Result};

/// Decode QR code(s) from an in-memory PNG/JPEG buffer using `rqrr`, falling back to Apple Vision
/// `VNDetectBarcodesRequest` on macOS strictly for validated PNG/JPEG inputs when `rqrr` finds
/// nothing (D9 / E1).
pub fn decode_qr_image_bytes(
    bytes: &[u8],
) -> std::result::Result<qr_image::QrDecodeResult, qr_image::QrImageError> {
    decode_qr_image_bytes_cancellable(bytes, Arc::new(AtomicBool::new(false)))
}

/// Cancellable variant of [`decode_qr_image_bytes`] for UI requests with explicit cancellation.
pub fn decode_qr_image_bytes_cancellable(
    bytes: &[u8],
    cancel: Arc<AtomicBool>,
) -> std::result::Result<qr_image::QrDecodeResult, qr_image::QrImageError> {
    decode_qr_image_bytes_replacing(bytes, cancel, None)
}

/// Replacement-aware variant of [`decode_qr_image_bytes_cancellable`] that excludes the same
/// form's just-cancelled active request (`replaced_cancel`) from the draining-worker gate.
pub fn decode_qr_image_bytes_replacing(
    bytes: &[u8],
    cancel: Arc<AtomicBool>,
    replaced_cancel: Option<Arc<AtomicBool>>,
) -> std::result::Result<qr_image::QrDecodeResult, qr_image::QrImageError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    #[cfg(target_os = "macos")]
    {
        qr_image::decode_qr_image_bytes_replacing(
            bytes,
            qr_image::DEFAULT_DECODE_BUDGET,
            now,
            cancel,
            replaced_cancel,
            Some(vision::detect_qr_in_image_bytes),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        qr_image::decode_qr_image_bytes_replacing(
            bytes,
            qr_image::DEFAULT_DECODE_BUDGET,
            now,
            cancel,
            replaced_cancel,
            None::<
                fn(
                    &[u8],
                    std::time::Duration,
                    &AtomicBool,
                ) -> std::result::Result<Vec<String>, qr_image::FallbackError>,
            >,
        )
    }
}

/// Decode QR code(s) from a macOS clipboard-only TIFF payload by converting it safely to PNG via
/// ImageIO + `NSBitmapImageRep` (bounded by TIFF pixel caps checked before conversion) inside the
/// shared decode worker pool. On non-macOS platforms, rejects with `UnsupportedFormat`.
pub fn decode_qr_clipboard_tiff_cancellable(
    tiff_bytes: &[u8],
    cancel: Arc<AtomicBool>,
) -> std::result::Result<qr_image::QrDecodeResult, qr_image::QrImageError> {
    decode_qr_clipboard_tiff_replacing(tiff_bytes, cancel, None)
}

/// Replacement-aware variant of [`decode_qr_clipboard_tiff_cancellable`].
pub fn decode_qr_clipboard_tiff_replacing(
    tiff_bytes: &[u8],
    cancel: Arc<AtomicBool>,
    replaced_cancel: Option<Arc<AtomicBool>>,
) -> std::result::Result<qr_image::QrDecodeResult, qr_image::QrImageError> {
    #[cfg(target_os = "macos")]
    {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        qr_image::decode_qr_clipboard_tiff_replacing(
            tiff_bytes,
            qr_image::DEFAULT_DECODE_BUDGET,
            now,
            cancel,
            replaced_cancel,
            vision::convert_clipboard_tiff_to_png,
            Some(vision::detect_qr_in_image_bytes),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (tiff_bytes, cancel, replaced_cancel);
        Err(qr_image::QrImageError::UnsupportedFormat)
    }
}

/// Decode QR code(s) from a PNG/JPEG image file strictly in memory (`<= 16 MiB`, `<= 8192²` for
/// PNG or `<= 24 MP` for JPEG, magic-sniffed), falling back to Apple Vision
/// `VNDetectBarcodesRequest` on macOS when `rqrr` finds nothing (D9 / E1).
pub fn decode_qr_image_file(
    path: &Path,
) -> std::result::Result<qr_image::QrDecodeResult, qr_image::QrImageError> {
    decode_qr_image_file_cancellable(path, Arc::new(AtomicBool::new(false)))
}

/// Cancellable variant of [`decode_qr_image_file`] for UI requests with explicit cancellation.
pub fn decode_qr_image_file_cancellable(
    path: &Path,
    cancel: Arc<AtomicBool>,
) -> std::result::Result<qr_image::QrDecodeResult, qr_image::QrImageError> {
    decode_qr_image_file_replacing(path, cancel, None)
}

/// Replacement-aware variant of [`decode_qr_image_file_cancellable`].
pub fn decode_qr_image_file_replacing(
    path: &Path,
    cancel: Arc<AtomicBool>,
    replaced_cancel: Option<Arc<AtomicBool>>,
) -> std::result::Result<qr_image::QrDecodeResult, qr_image::QrImageError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    #[cfg(target_os = "macos")]
    {
        qr_image::decode_qr_image_file_replacing(
            path,
            qr_image::DEFAULT_DECODE_BUDGET,
            now,
            cancel,
            replaced_cancel,
            Some(vision::detect_qr_in_image_bytes),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        qr_image::decode_qr_image_file_replacing(
            path,
            qr_image::DEFAULT_DECODE_BUDGET,
            now,
            cancel,
            replaced_cancel,
            None::<
                fn(
                    &[u8],
                    std::time::Duration,
                    &AtomicBool,
                ) -> std::result::Result<Vec<String>, qr_image::FallbackError>,
            >,
        )
    }
}

/// The gateway registry, with P2P device keys and password sign-in sessions in the Keychain.
/// Legacy gateway session tokens stay where they were (N7 / D5).
pub fn manager(directory: String) -> Result<Arc<MultiGatewayManager>> {
    MultiGatewayManager::with_p2p_key_store(directory, Arc::new(keychain::KeychainP2pKeyStore))
}

/// Gives the core its worklet host and lets sleep, wake and network changes reach it. Call on
/// the core's runtime.
pub fn attach(
    client: &Arc<HermesClient>,
    on_lifecycle: impl Fn(lifecycle::LifecycleEvent) + Send + Sync + 'static,
) {
    let executable = std::env::current_exe().unwrap_or_default();
    let (runtime_override, entry_override, source) = debug_overrides(&executable);
    let runtime = transport::Runtime::locate(&executable, runtime_override, entry_override, source);
    client.set_p2p_transport(Arc::new(transport::ProcessP2pTransport::new(runtime)));
    lifecycle::start(tokio::runtime::Handle::current(), client.clone(), on_lifecycle);
}

/// Enables or disables `NWPathMonitor` and lifecycle network-change delivery depending on whether
/// any P2P gateways are registered.
pub fn set_has_p2p_gateways(has_p2p: bool) {
    lifecycle::set_has_p2p(has_p2p);
    system::set_network_monitoring(has_p2p);
}

/// Stops any active camera scanner, `NWPathMonitor`, and shuts down the P2P lifecycle + child
/// worklet cleanly on quit.
pub fn shutdown() {
    camera::stop();
    system::set_network_monitoring(false);
    lifecycle::shutdown();
}

/// Environment overrides and source-tree worklet fallback are strictly debug-only so release
/// builds cannot be redirected to an attacker-chosen binary via `launchctl setenv` (N7).
#[cfg(debug_assertions)]
fn debug_overrides(
    executable: &Path,
) -> (
    Option<std::ffi::OsString>,
    Option<std::ffi::OsString>,
    Option<&'static Path>,
) {
    let source = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../p2p-worklet/src/index-stdio.cjs"
    ));
    let mut runtime = std::env::var_os("ANGELOS_P2P_RUNTIME").filter(|v| !v.is_empty());
    let entry = std::env::var_os("ANGELOS_P2P_ENTRY").filter(|v| !v.is_empty());
    // Development bundles (`./run-macos.sh`, `cargo run`) may not bundle `bare`; if no bundled
    // `bare` exists beside the executable and the repo's stdio worklet is present, fall back to
    // `node` automatically so P2P works out of the box in debug builds.
    if runtime.is_none()
        && !transport::Runtime::locate(executable, None, None, None)
            .program
            .is_file()
        && source.is_file()
    {
        runtime = find_dev_node();
    }
    (runtime, entry, Some(source))
}

#[cfg(debug_assertions)]
fn find_dev_node() -> Option<std::ffi::OsString> {
    if let Some(path) = std::env::var_os("PATH")
        && let Some(found) = std::env::split_paths(&path)
            .map(|dir| dir.join("node"))
            .find(|candidate| candidate.is_file())
    {
        return Some(found.into_os_string());
    }
    for fallback in ["/opt/homebrew/bin/node", "/usr/local/bin/node"] {
        let candidate = Path::new(fallback);
        if candidate.is_file() {
            return Some(candidate.as_os_str().to_owned());
        }
    }
    None
}

#[cfg(not(debug_assertions))]
fn debug_overrides(
    _executable: &Path,
) -> (
    Option<std::ffi::OsString>,
    Option<std::ffi::OsString>,
    Option<&'static Path>,
) {
    (None, None, None)
}
