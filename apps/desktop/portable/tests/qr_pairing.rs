//! Portable Linux tests for macOS E1 QR-pairing:
//! - Decoding every CLI-generated core QR fixture PNG (`minimal`, `unicode-name`, `bootstrap`,
//!   `version-15`) into the exact pairing link and preview: plain, inverted, scaled, bordered,
//!   noisy/JPEG, transparent PNG, and from disk.
//! - Bounds rejections: `> 16 MiB` bytes/file, `> 8192×8192` header dimensions (decompression
//!   bomb), non-file path, and time budget exhaustion, plus Vision fallback invocation contract.
//! - Multi-QR screenshots (normal + inverted mixed → `Multiple`, never silently picking one;
//!   identical duplicate QRs → deduplicated to `Single`).
//! - OS URL queue (`PairLinkRouter`): cold-launch buffering, capacity cap, deduplication,
//!   frontmost-window routing, links-only parsing, zero secret leakage in `Debug`/errors, and
//!   D3 `decide_route` occupancy rules.

use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use hermes_core::{
    P2pPairingInputError, p2p::invite::encode_invite_code, parse_p2p_pair_link_at,
};
use hermes_desktop_portable::{
    pair_link_queue::{
        ActiveImageDecode, ActiveInviteKey, BUSY_PAIRING_NOTICE, BUSY_SETTINGS_NOTICE,
        DEDUPE_WINDOW, FormOccupancy, ImageDecodeGuard, IncomingPairLink, InviteEditDecision,
        MAX_PENDING_LINKS, P2pPasteTarget, PairLinkRouter, RouteDecision,
        decide_invite_field_edit, decide_p2p_paste_target, decide_route, should_focus_p2p_form,
    },
    qr_image::{
        AllowedQrImageFormat, BoundedPasteboardSource, BoundedPasteboardText, ClipboardImagePick,
        DEFAULT_DECODE_BUDGET, FallbackError, MAX_CLIPBOARD_TEXT_BYTES, MAX_IMAGE_BYTES,
        P2pPasteboardPayload, QrDecodeResult, QrImageError, active_decode_workers,
        classify_qr_payloads, decode_qr_clipboard_tiff_replacing,
        decode_qr_image_bytes_cancellable, decode_qr_image_bytes_replacing,
        decode_qr_image_bytes_with_fallback, decode_qr_image_bytes_with_options,
        decode_qr_image_file_replacing, decode_qr_image_file_with_fallback,
        decode_qr_image_file_with_options, decode_workers_started, has_draining_decode_worker,
        has_draining_decode_worker_excluding, read_p2p_pasteboard_from_source,
    },
};
use image::{
    DynamicImage, GrayImage, ImageFormat, Luma, Rgba, RgbaImage, imageops::FilterType,
};

const FIXTURE_NOW: u64 = 1_700_000_000;
const FIXTURES: &[&str] = &["minimal", "unicode-name", "bootstrap", "version-15"];
/// Generous wall-clock budget for unoptimized (`opt-level = 0`) debug test runs on shared hosts;
/// timeout enforcement itself is tested explicitly with `Duration::ZERO`.
const TEST_DECODE_BUDGET: Duration = Duration::from_secs(30);

/// Serialize tests sharing the global QR decode worker pool so timeout/draining-worker tests
/// never race against normal decode tests running concurrently in the same binary.
fn lock_decode_pool() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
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

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../core/tests/fixtures/qr")
}

fn load_fixture(name: &str) -> (PathBuf, Vec<u8>, String) {
    let dir = fixture_dir();
    let png_path = dir.join(format!("{name}.png"));
    let link_path = dir.join(format!("{name}.link.txt"));
    let png_bytes = fs::read(&png_path).unwrap_or_else(|e| panic!("read {png_path:?}: {e}"));
    let link = fs::read_to_string(&link_path)
        .unwrap_or_else(|e| panic!("read {link_path:?}: {e}"))
        .trim()
        .to_owned();
    (png_path, png_bytes, link)
}

fn encode_png(img: &DynamicImage) -> Vec<u8> {
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .expect("encode PNG");
    out
}

fn encode_jpeg(img: &DynamicImage) -> Vec<u8> {
    let mut out = Vec::new();
    img.to_rgb8()
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
        .expect("encode JPEG");
    out
}

fn assert_matches_link(
    label: &str,
    result: Result<QrDecodeResult, QrImageError>,
    expected_link: &str,
) {
    let expected = parse_p2p_pair_link_at(expected_link.to_owned(), FIXTURE_NOW)
        .expect("fixture link must parse via core");
    let decoded = match result {
        Ok(QrDecodeResult::Single(parsed)) => parsed,
        other => panic!("{label}: expected Single invite, got {other:?}"),
    };
    assert!(decoded.from_link, "{label}: expected from_link=true");
    assert_eq!(decoded.preview, expected.preview, "{label}: preview mismatch");
    // Compare canonical secret only inside tests to prove byte-identical QR round-trip.
    let expected_code = expected.secret.reveal();
    let decoded_code = decoded.secret.reveal();
    assert_eq!(decoded_code, expected_code, "{label}: canonical code mismatch");
    assert_eq!(
        format!("hermes-p2p://pair?code={decoded_code}"),
        expected_link,
        "{label}: round-trip link mismatch"
    );
    // Redacted Debug must never leak the bearer secret.
    let dbg = format!("{decoded:?}");
    assert!(!dbg.contains(&expected_code), "{label}: Debug leaked secret");
}

#[test]
fn decodes_every_core_qr_fixture_plain_inverted_scaled_noisy_bordered_and_transparent() {
    let _pool_lock = lock_decode_pool();
    for &name in FIXTURES {
        let (png_path, png_bytes, expected_link) = load_fixture(name);

        // 1. Plain fixture PNG bytes (in memory).
        assert_matches_link(
            &format!("{name}/plain"),
            decode_qr_image_bytes_with_options(&png_bytes, TEST_DECODE_BUDGET, FIXTURE_NOW),
            &expected_link,
        );

        // 2. From disk via bounded reader.
        assert_matches_link(
            &format!("{name}/file"),
            decode_qr_image_file_with_options(&png_path, TEST_DECODE_BUDGET, FIXTURE_NOW),
            &expected_link,
        );

        let base_gray = image::load_from_memory(&png_bytes)
            .expect("load fixture PNG")
            .to_luma8();
        let (w, h) = base_gray.dimensions();

        // 3. Inverted (dark-background terminal screenshot).
        let mut inverted = base_gray.clone();
        for p in inverted.as_mut() {
            *p = 255 - *p;
        }
        let inv_png = encode_png(&DynamicImage::ImageLuma8(inverted));
        assert_matches_link(
            &format!("{name}/inverted"),
            decode_qr_image_bytes_with_options(&inv_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
            &expected_link,
        );

        // 4. Scaled down (0.65x) and scaled up (1.75x, Retina screenshot).
        for (tag, num, den) in [("scaled-down", 65u32, 100u32), ("scaled-up", 175, 100)] {
            let sw = (w * num / den).max(1);
            let sh = (h * num / den).max(1);
            let resized = image::imageops::resize(&base_gray, sw, sh, FilterType::Triangle);
            let scaled_png = encode_png(&DynamicImage::ImageLuma8(resized));
            assert_matches_link(
                &format!("{name}/{tag}"),
                decode_qr_image_bytes_with_options(&scaled_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
                &expected_link,
            );
        }

        // 5. Off-center border + deterministic pixel noise (simulating a desktop screenshot)
        //    tested as both PNG and lossy JPEG.
        let canvas_w = w + 160;
        let canvas_h = h + 140;
        let mut bordered = GrayImage::from_pixel(canvas_w, canvas_h, Luma([42u8]));
        for y in 0..h {
            for x in 0..w {
                let src = base_gray.get_pixel(x, y).0[0] as i16;
                // Deterministic pseudo-noise in [-14, +14] without external RNG dependency.
                let hash = (x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263)) % 29;
                let delta = (hash as i16) - 14;
                let noisy = (src + delta).clamp(0, 255) as u8;
                bordered.put_pixel(x + 96, y + 52, Luma([noisy]));
            }
        }
        let noisy_img = DynamicImage::ImageLuma8(bordered);
        let noisy_png = encode_png(&noisy_img);
        assert_matches_link(
            &format!("{name}/border+noise-png"),
            decode_qr_image_bytes_with_options(&noisy_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
            &expected_link,
        );
        let noisy_jpg = encode_jpeg(&noisy_img);
        assert_matches_link(
            &format!("{name}/border+noise-jpeg"),
            decode_qr_image_bytes_with_options(&noisy_jpg, TEST_DECODE_BUDGET, FIXTURE_NOW),
            &expected_link,
        );

        // 6. Transparent PNG background (white pixels encoded as RGBA [0, 0, 0, 0]): must
        //    composite over white so the QR doesn't turn solid black.
        let mut rgba = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let luma = base_gray.get_pixel(x, y).0[0];
                let px = if luma > 127 {
                    Rgba([0, 0, 0, 0])
                } else {
                    Rgba([0, 0, 0, 255])
                };
                rgba.put_pixel(x, y, px);
            }
        }
        let alpha_png = encode_png(&DynamicImage::ImageRgba8(rgba));
        assert_matches_link(
            &format!("{name}/transparent-bg"),
            decode_qr_image_bytes_with_options(&alpha_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
            &expected_link,
        );
    }
}

/// Build a syntactically valid minimal PNG whose IHDR claims `width × height` (without
/// allocating huge pixel data) so header-dimension bomb checks can be verified instantaneously.
fn png_with_claimed_dimensions(width: u32, height: u32) -> Vec<u8> {
    // Take a real 1x1 PNG and rewrite IHDR width, height, and CRC-32.
    let tiny = encode_png(&DynamicImage::ImageLuma8(GrayImage::from_pixel(
        1,
        1,
        Luma([255]),
    )));
    let mut bytes = tiny;
    // PNG layout: 8-byte signature, 4-byte length (13), 4-byte "IHDR", 4-byte width, 4-byte height...
    assert_eq!(&bytes[12..16], b"IHDR");
    bytes[16..20].copy_from_slice(&width.to_be_bytes());
    bytes[20..24].copy_from_slice(&height.to_be_bytes());
    let crc = crc32_ieee(&bytes[12..29]);
    bytes[29..33].copy_from_slice(&crc.to_be_bytes());
    bytes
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

#[test]
fn rejects_oversize_bytes_dimensions_non_files_timeouts_and_enforces_fallback_contract() {
    let _pool_lock = lock_decode_pool();
    let (_, minimal_png, minimal_link) = load_fixture("minimal");

    // 1. > 16 MiB raw byte slice rejected immediately without invoking fallback.
    let oversized = vec![0u8; MAX_IMAGE_BYTES + 1];
    let fallback_calls = Arc::new(AtomicUsize::new(0));
    let fallback_calls_w = fallback_calls.clone();
    let link_for_oversize = minimal_link.clone();
    let err = decode_qr_image_bytes_with_fallback(
        &oversized,
        DEFAULT_DECODE_BUDGET,
        FIXTURE_NOW,
        Some(move |_: &[u8], _, _: &AtomicBool| {
            fallback_calls_w.fetch_add(1, Ordering::SeqCst);
            Ok(vec![link_for_oversize])
        }),
    )
    .expect_err("oversized buffer must fail");
    assert_eq!(err, QrImageError::FileTooLarge);
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);

    // 2. > 16 MiB file on disk and non-file (directory) rejected by file reader.
    let tmp = std::env::temp_dir().join(format!("angelos-qr-bounds-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let dir_err =
        decode_qr_image_file_with_options(&tmp, DEFAULT_DECODE_BUDGET, FIXTURE_NOW).unwrap_err();
    assert_eq!(dir_err, QrImageError::NotAFile);

    let big_file = tmp.join("too-big.png");
    let f = fs::File::create(&big_file).unwrap();
    f.set_len((MAX_IMAGE_BYTES + 1) as u64).unwrap();
    drop(f);
    let file_err = decode_qr_image_file_with_options(&big_file, DEFAULT_DECODE_BUDGET, FIXTURE_NOW)
        .unwrap_err();
    assert_eq!(file_err, QrImageError::FileTooLarge);
    let _ = fs::remove_dir_all(&tmp);

    // 3. Dimensions > 8192 (width or height or decompression bomb) rejected before allocation.
    for (w, h) in [(8_193, 64), (64, 8_193), (16_384, 16_384)] {
        let bomb = png_with_claimed_dimensions(w, h);
        let err = decode_qr_image_bytes_with_options(&bomb, DEFAULT_DECODE_BUDGET, FIXTURE_NOW)
            .expect_err("oversize dimensions must fail");
        assert_eq!(err, QrImageError::DimensionsTooLarge, "{w}x{h}");
    }

    // 4. Default budget is bounded and zero time budget is rejected cleanly as TimedOut.
    assert!(DEFAULT_DECODE_BUDGET > Duration::ZERO && DEFAULT_DECODE_BUDGET <= Duration::from_secs(10));
    let err = decode_qr_image_bytes_with_options(&minimal_png, Duration::ZERO, FIXTURE_NOW)
        .expect_err("zero budget must time out");
    assert_eq!(err, QrImageError::TimedOut);

    // 5. Blank image → NoQrFound when no fallback; invokes fallback when provided.
    let blank = encode_png(&DynamicImage::ImageLuma8(GrayImage::from_pixel(
        200,
        200,
        Luma([240]),
    )));
    assert_eq!(
        decode_qr_image_bytes_with_options(&blank, TEST_DECODE_BUDGET, FIXTURE_NOW).unwrap_err(),
        QrImageError::NoQrFound
    );
    let fallback_hit = Arc::new(AtomicUsize::new(0));
    let fallback_hit_w = fallback_hit.clone();
    let link_for_blank = minimal_link.clone();
    let via_fallback = decode_qr_image_bytes_with_fallback(
        &blank,
        TEST_DECODE_BUDGET,
        FIXTURE_NOW,
        Some(move |_: &[u8], _, _: &AtomicBool| {
            fallback_hit_w.fetch_add(1, Ordering::SeqCst);
            Ok(vec![link_for_blank])
        }),
    );
    assert_eq!(fallback_hit.load(Ordering::SeqCst), 1);
    assert_matches_link("vision-fallback-on-blank", via_fallback, &minimal_link);

    // 6. Fallback MUST NOT run when `rqrr` already decoded the QR.
    let skipped = Arc::new(AtomicUsize::new(0));
    let skipped_w = skipped.clone();
    let via_rqrr = decode_qr_image_bytes_with_fallback(
        &minimal_png,
        TEST_DECODE_BUDGET,
        FIXTURE_NOW,
        Some(move |_: &[u8], _, _: &AtomicBool| {
            skipped_w.fetch_add(1, Ordering::SeqCst);
            Ok(vec![])
        }),
    );
    assert_eq!(skipped.load(Ordering::SeqCst), 0);
    assert_matches_link("rqrr-skips-fallback", via_rqrr, &minimal_link);

    // 7. Non-PNG/non-JPEG containers (including HEIC) are rejected BEFORE spawning a worker and
    //    NEVER reach the Vision fallback; fallback errors propagate cleanly for validated PNG/JPEG.
    let fake_heic = b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic";
    let started_before = decode_workers_started();
    let heic_fallback_calls = Arc::new(AtomicUsize::new(0));
    let heic_fallback_calls_w = heic_fallback_calls.clone();
    let err = decode_qr_image_bytes_with_fallback(
        fake_heic,
        DEFAULT_DECODE_BUDGET,
        FIXTURE_NOW,
        Some(move |_: &[u8], _, _: &AtomicBool| {
            heic_fallback_calls_w.fetch_add(1, Ordering::SeqCst);
            Err(FallbackError::DimensionsTooLarge)
        }),
    )
    .unwrap_err();
    assert_eq!(err, QrImageError::UnsupportedFormat);
    assert_eq!(err.message(), "Use a PNG or JPEG screenshot.");
    assert_eq!(heic_fallback_calls.load(Ordering::SeqCst), 0);
    assert_eq!(decode_workers_started(), started_before);

    let err = decode_qr_image_bytes_with_fallback(
        &blank,
        TEST_DECODE_BUDGET,
        FIXTURE_NOW,
        Some(|_: &[u8], _, _: &AtomicBool| Err(FallbackError::DimensionsTooLarge)),
    )
    .unwrap_err();
    assert_eq!(err, QrImageError::DimensionsTooLarge);

    let err = decode_qr_image_bytes_with_fallback(
        &blank,
        TEST_DECODE_BUDGET,
        FIXTURE_NOW,
        Some(|_: &[u8], _, _: &AtomicBool| Err(FallbackError::UnsupportedFormat)),
    )
    .unwrap_err();
    assert_eq!(err, QrImageError::UnsupportedFormat);

    // 8. Non-Hermes and invalid Hermes payloads never echo raw secrets or content.
    let non_hermes = classify_qr_payloads(&["https://evil.example/secret-token".into()], FIXTURE_NOW)
        .unwrap_err();
    assert_eq!(non_hermes, QrImageError::NotHermes);
    assert!(!non_hermes.message().contains("evil.example"));
    assert!(!non_hermes.message().contains("secret-token"));

    let (_, raw_code) =
        encode_invite_code(&"ab".repeat(32), &[9; 32], 4_000_000_000, Some("Home"), None).unwrap();
    let future_link = format!("hermes-p2p://pair-v2?code={raw_code}");
    let unsupported = classify_qr_payloads(&[future_link], FIXTURE_NOW).unwrap_err();
    assert!(matches!(
        unsupported,
        QrImageError::InvalidInvite(P2pPairingInputError::UnsupportedLink { .. })
    ));
    assert!(unsupported.message().contains("Update Angelos"));
    assert!(!unsupported.message().contains(&raw_code));
}

#[test]
fn multi_qr_image_returns_all_distinct_invites_for_selection_and_deduplicates_identical_qrs() {
    let _pool_lock = lock_decode_pool();
    let (_, minimal_png, minimal_link) = load_fixture("minimal");
    let (_, bootstrap_png, bootstrap_link) = load_fixture("bootstrap");

    let img_a = image::load_from_memory(&minimal_png).unwrap().to_luma8();
    let mut img_b = image::load_from_memory(&bootstrap_png).unwrap().to_luma8();
    // Invert the second QR so the composite contains BOTH a normal QR and an inverted QR!
    for p in img_b.as_mut() {
        *p = 255 - *p;
    }

    let gap = 64u32;
    let margin = 48u32;
    let total_w = margin * 2 + img_a.width() + gap + img_b.width();
    let total_h = margin * 2 + img_a.height().max(img_b.height());
    let mut composite = GrayImage::from_pixel(total_w, total_h, Luma([128u8]));
    image::imageops::overlay(&mut composite, &img_a, i64::from(margin), i64::from(margin));
    image::imageops::overlay(
        &mut composite,
        &img_b,
        i64::from(margin + img_a.width() + gap),
        i64::from(margin),
    );
    let multi_png = encode_png(&DynamicImage::ImageLuma8(composite));

    let res = decode_qr_image_bytes_with_options(&multi_png, TEST_DECODE_BUDGET, FIXTURE_NOW)
        .expect("multi-QR image should decode");
    let dbg = format!("{res:?}");

    let choices = match res {
        QrDecodeResult::Multiple(choices) => choices,
        QrDecodeResult::Single(_) => {
            panic!("multi-QR image MUST return Multiple for user selection, never silently pick one")
        }
    };
    assert_eq!(choices.len(), 2, "expected both distinct invites");

    let exp_min = parse_p2p_pair_link_at(minimal_link, FIXTURE_NOW).unwrap();
    let exp_boot = parse_p2p_pair_link_at(bootstrap_link, FIXTURE_NOW).unwrap();
    let ids: Vec<&str> = choices.iter().map(|c| c.preview.invite_id.as_str()).collect();
    assert!(ids.contains(&exp_min.preview.invite_id.as_str()));
    assert!(ids.contains(&exp_boot.preview.invite_id.as_str()));

    // Debug output of QrDecodeResult::Multiple must NEVER leak either bearer secret.
    assert!(!dbg.contains(&exp_min.secret.reveal()));
    assert!(!dbg.contains(&exp_boot.secret.reveal()));

    // Now test two copies of the SAME QR (normal + inverted) in one image → deduplicated to Single!
    let mut img_a_inv = img_a.clone();
    for p in img_a_inv.as_mut() {
        *p = 255 - *p;
    }
    let dup_w = margin * 2 + img_a.width() * 2 + gap;
    let dup_h = margin * 2 + img_a.height();
    let mut dup_canvas = GrayImage::from_pixel(dup_w, dup_h, Luma([128u8]));
    image::imageops::overlay(&mut dup_canvas, &img_a, i64::from(margin), i64::from(margin));
    image::imageops::overlay(
        &mut dup_canvas,
        &img_a_inv,
        i64::from(margin + img_a.width() + gap),
        i64::from(margin),
    );
    let dup_png = encode_png(&DynamicImage::ImageLuma8(dup_canvas));
    let (_, _, exp_link) = load_fixture("minimal");
    assert_matches_link(
        "duplicate-same-qr-deduped",
        decode_qr_image_bytes_with_options(&dup_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
        &exp_link,
    );
}

#[test]
fn url_queue_buffers_early_links_deduplicates_routes_to_frontmost_and_enforces_d3_occupancy() {
    let (_, _, link_a) = load_fixture("minimal");
    let (_, _, link_b) = load_fixture("bootstrap");
    let (_, _, link_c) = load_fixture("unicode-name");
    let parsed_a = parse_p2p_pair_link_at(link_a.clone(), FIXTURE_NOW).unwrap();
    let parsed_b = parse_p2p_pair_link_at(link_b.clone(), FIXTURE_NOW).unwrap();
    let parsed_c = parse_p2p_pair_link_at(link_c.clone(), FIXTURE_NOW).unwrap();

    let mut router = PairLinkRouter::new();
    let t0 = Instant::now();

    // 1. Cold launch: early URLs arrive before any window exists; duplicate delivery within
    //    DEDUPE_WINDOW is coalesced.
    router.enqueue_urls_at(vec![link_a.clone(), link_a.clone()], FIXTURE_NOW, t0);
    assert_eq!(router.pending_len(), 1);

    // Raw invite code delivered to OS URL handler is rejected as links-only (`not_hermes`).
    let raw_code = parsed_a.secret.reveal();
    router.enqueue_urls_at(vec![raw_code.clone()], FIXTURE_NOW, t0);
    assert_eq!(router.pending_len(), 2);

    // Register first window → immediately drains buffered items in FIFO order.
    let (win1, mut rx1) = router.register_window();
    assert_eq!(router.pending_len(), 0);

    let first = rx1.try_recv().expect("buffered valid link");
    let first_dbg = format!("{first:?}");
    assert!(!first_dbg.contains(&raw_code), "Debug leaked secret: {first_dbg}");
    match first {
        IncomingPairLink::Valid(input) => {
            assert!(input.from_link);
            assert_eq!(input.preview, parsed_a.preview);
        }
        other => panic!("expected Valid, got {other:?}"),
    }

    let second = rx1.try_recv().expect("buffered raw-code rejection");
    match second {
        IncomingPairLink::Error { code, message } => {
            assert_eq!(code, "not_hermes");
            assert!(!message.contains(&raw_code));
        }
        other => panic!("expected Error, got {other:?}"),
    }
    assert!(rx1.try_recv().is_err());

    // 2. Frontmost window routing across two windows.
    let (win2, mut rx2) = router.register_window();
    // win2 is now the active frontmost window.
    router.enqueue_urls_at(vec![link_b.clone()], FIXTURE_NOW, t0);
    assert!(rx1.try_recv().is_err());
    match rx2.try_recv().expect("win2 should receive link_b") {
        IncomingPairLink::Valid(input) => assert_eq!(input.preview, parsed_b.preview),
        other => panic!("expected Valid, got {other:?}"),
    }

    // Focus win1 → subsequent links route to win1.
    router.mark_window_active(win1);
    router.enqueue_urls_at(vec![link_c.clone()], FIXTURE_NOW, t0);
    assert!(rx2.try_recv().is_err());
    match rx1.try_recv().expect("win1 should receive link_c") {
        IncomingPairLink::Valid(input) => assert_eq!(input.preview, parsed_c.preview),
        other => panic!("expected Valid, got {other:?}"),
    }

    // Re-delivering link_a AFTER DEDUPE_WINDOW succeeds again, and falls back to win2 after win1
    // unregisters.
    router.unregister_window(win1);
    let t_later = t0 + DEDUPE_WINDOW + Duration::from_millis(50);
    router.enqueue_urls_at(vec![link_a.clone()], FIXTURE_NOW, t_later);
    match rx2.try_recv().expect("win2 fallback should receive link_a") {
        IncomingPairLink::Valid(input) => assert_eq!(input.preview, parsed_a.preview),
        other => panic!("expected Valid, got {other:?}"),
    }

    // Unregistering all windows resumes in-memory buffering (bounded at MAX_PENDING_LINKS).
    router.unregister_window(win2);
    for i in 0..(MAX_PENDING_LINKS + 4) {
        let (_, code) = encode_invite_code(
            &"cd".repeat(32),
            &[i as u8; 32],
            4_000_000_000,
            Some("Cap"),
            None,
        )
        .unwrap();
        router.enqueue_urls_at(
            vec![format!("hermes-p2p://pair?code={code}")],
            FIXTURE_NOW,
            t_later,
        );
    }
    assert_eq!(router.pending_len(), MAX_PENDING_LINKS);

    // 3. D3 form-occupancy routing rules (`decide_route`).
    let key_a = ActiveInviteKey::of(&parsed_a);
    let key_b = ActiveInviteKey::of(&parsed_b);

    assert_eq!(
        decide_route(FormOccupancy::Ready, true, Some(&key_a)),
        RouteDecision::Load
    );
    assert_eq!(
        decide_route(FormOccupancy::Ready, false, None),
        RouteDecision::Load
    );
    assert_eq!(
        decide_route(FormOccupancy::PairingInFlight, true, Some(&key_a)),
        RouteDecision::BusyNotice(BUSY_PAIRING_NOTICE)
    );
    assert_eq!(
        decide_route(FormOccupancy::HasValidInvite(&key_a), true, Some(&key_a)),
        RouteDecision::DuplicateNoOp
    );
    assert_eq!(
        decide_route(FormOccupancy::HasValidInvite(&key_a), true, Some(&key_b)),
        RouteDecision::PromptReplace
    );
    assert_eq!(
        decide_route(FormOccupancy::HasValidInvite(&key_a), false, None),
        RouteDecision::ErrorNoticeWithoutReplacing
    );
    assert_eq!(
        decide_route(FormOccupancy::EditingSavedGateway, true, Some(&key_a)),
        RouteDecision::PromptReplace
    );
    assert_eq!(
        decide_route(FormOccupancy::EditingSavedGateway, false, None),
        RouteDecision::ErrorNoticeWithoutReplacing
    );
    // Unrelated Settings work (confirm prompt, sub-editor, unsaved config, in-flight request)
    // must NEVER be wiped by an external link (Claude 2).
    assert_eq!(
        decide_route(FormOccupancy::SettingsBusy, true, Some(&key_a)),
        RouteDecision::DeferWhileBusy(BUSY_SETTINGS_NOTICE)
    );
    assert_eq!(
        decide_route(FormOccupancy::SettingsBusy, false, None),
        RouteDecision::ErrorNoticeWithoutReplacing
    );

    // 4. Keyboard paste / invite-field edit replacement protection (Codex 2 / Codex 3).
    // External/independent invite A loaded -> pasting B must prompt Replace, never overwrite.
    assert_eq!(
        decide_invite_field_edit(true, true, Some(&key_a), false, Some(&key_b)),
        InviteEditDecision::PromptReplaceKeepCurrent
    );
    // Codex 3: after choosing Replace (which loads B as Manual independently of the empty field),
    // clicking the invite field fires a non-text cursor notification (`text_changed = false`)
    // that MUST be ignored rather than triggering `ClearManual` and erasing B!
    assert_eq!(
        decide_invite_field_edit(false, true, Some(&key_b), true, None),
        InviteEditDecision::IgnoreNonTextEvent
    );
    // Even a stray empty-field text event while loaded independently preserves B.
    assert_eq!(
        decide_invite_field_edit(true, true, Some(&key_b), true, None),
        InviteEditDecision::KeepLoadedIndependent
    );
    // Same protection when clicking the invite field while a replacement banner is pending on a
    // manual invite whose field was cleared.
    assert_eq!(
        decide_invite_field_edit(false, false, Some(&key_a), true, None),
        InviteEditDecision::IgnoreNonTextEvent
    );
    // Independent invite loaded -> pasting same code is DuplicateKeepCurrent preserving source.
    assert_eq!(
        decide_invite_field_edit(true, true, Some(&key_a), false, Some(&key_a)),
        InviteEditDecision::DuplicateKeepCurrent
    );
    // Independent invite loaded -> invalid text does not wipe the loaded confirmation.
    assert_eq!(
        decide_invite_field_edit(true, true, Some(&key_a), false, None),
        InviteEditDecision::ShowErrorKeepCurrent
    );
    // Manual invite in field -> pasting a DIFFERENT valid invite prompts Replace.
    assert_eq!(
        decide_invite_field_edit(true, false, Some(&key_a), false, Some(&key_b)),
        InviteEditDecision::PromptReplaceKeepCurrent
    );
    // Manual invite in field -> clearing field clears manual parsed state; editing shows error.
    assert_eq!(
        decide_invite_field_edit(true, false, Some(&key_a), true, None),
        InviteEditDecision::ClearManual
    );
    assert_eq!(
        decide_invite_field_edit(true, false, Some(&key_a), false, None),
        InviteEditDecision::ShowManualError
    );
    // Empty form -> typing/pasting a valid invite loads Manual directly.
    assert_eq!(
        decide_invite_field_edit(true, false, None, false, Some(&key_a)),
        InviteEditDecision::LoadManual
    );

    // 4b. ⌘V focus restoration policy on reopened Settings / tab switch / Keep current (Codex 4 / Agy 4).
    assert!(should_focus_p2p_form(true, false, true, false));
    assert!(!should_focus_p2p_form(false, false, true, false)); // on another Settings page
    assert!(!should_focus_p2p_form(true, true, true, false)); // confirm modal open
    assert!(!should_focus_p2p_form(true, false, false, false)); // saved gateway or Direct/SSH
    assert!(!should_focus_p2p_form(true, false, true, true)); // showing Pending confirmation screen

    // 5. Image decode guard prevents cancelled form's late result from matching a reopened form
    //    (Codex 5).
    let mut guard = ImageDecodeGuard::new();
    let form_a = guard.next_form_id();
    let req_a = guard.next_ticket(form_a);
    // User cancels form A, reopens form B, and starts image B.
    let form_b = guard.next_form_id();
    let req_b = guard.next_ticket(form_b);
    assert_ne!(form_a, form_b);
    assert_ne!(req_a.request_id, req_b.request_id);
    assert!(
        !ImageDecodeGuard::matches(form_b, Some(req_b), req_a),
        "late result from cancelled form A must never match form B's active decode"
    );
    assert!(ImageDecodeGuard::matches(form_b, Some(req_b), req_b));
    assert!(
        !ImageDecodeGuard::matches(form_b, None, req_b),
        "timed-out/cleared decode must ignore late completion"
    );
}

/// Extract the exact monochrome QR module grid (`true` = dark, `false` = light) from a
/// CLI-generated fixture PNG (`core/tests/fixtures/qr/*.png`, 8 px/module with 4-module quiet
/// zone), verifying every 8×8 module cell is uniform.
fn extract_cli_module_grid(png_bytes: &[u8]) -> Vec<Vec<bool>> {
    const MODULE_PX: u32 = 8;
    let gray = image::load_from_memory(png_bytes)
        .expect("load CLI fixture PNG")
        .to_luma8();
    let (w, h) = gray.dimensions();
    assert_eq!(w, h, "CLI QR fixture PNG must be square");
    assert_eq!(w % MODULE_PX, 0, "CLI QR fixture PNG must be 8 px/module");
    let modules = (w / MODULE_PX) as usize;
    let mut grid = vec![vec![false; modules]; modules];
    for my in 0..modules {
        for mx in 0..modules {
            let sample = gray
                .get_pixel((mx as u32) * MODULE_PX, (my as u32) * MODULE_PX)
                .0[0];
            assert!(
                sample == 0 || sample == 255,
                "CLI fixture module ({mx},{my}) must be pure black/white, got {sample}"
            );
            for dy in 0..MODULE_PX {
                for dx in 0..MODULE_PX {
                    let px = gray
                        .get_pixel((mx as u32) * MODULE_PX + dx, (my as u32) * MODULE_PX + dy)
                        .0[0];
                    assert_eq!(px, sample, "non-uniform 8x8 cell at ({mx},{my})");
                }
            }
            grid[my][mx] = sample == 0;
        }
    }
    grid
}

/// Render a module grid in the exact Unicode half-block ANSI SGR format emitted on stderr by
/// `hermes-p2p invite` (`src/qr-render.mjs::renderQrUnicode`), including the trailing caption.
fn render_cli_half_block_terminal(grid: &[Vec<bool>], sgr: &str) -> String {
    const SGR_RESET: &str = "\x1b[0m";
    const CAPTION: &str = "This QR is your invite — a live credential until used or expired. \
        Scan it with Angelos → Add gateway → Scan QR (preferred) or your camera app; \
        clear the screen after pairing.";
    let total = grid.len();
    let mut out = String::from("\n");
    let mut y = 0;
    while y < total {
        out.push_str(sgr);
        for x in 0..total {
            let top = grid[y][x];
            let bottom = if y + 1 < total { grid[y + 1][x] } else { false };
            let ch = match (top, bottom) {
                (true, true) => '\u{2588}',   // █
                (true, false) => '\u{2580}',  // ▀
                (false, true) => '\u{2584}',  // ▄
                (false, false) => ' ',
            };
            out.push(ch);
        }
        out.push_str(SGR_RESET);
        out.push('\n');
        y += 2;
    }
    out.push_str(CAPTION);
    out.push('\n');
    out
}

/// Render a module grid in the exact ASCII double-width ANSI SGR format emitted by
/// `hermes-p2p invite --qr=ascii` (`src/qr-render.mjs::renderQrAscii`).
fn render_cli_ascii_terminal(grid: &[Vec<bool>], sgr: &str) -> String {
    const SGR_RESET: &str = "\x1b[0m";
    let mut out = String::from("\n");
    for row in grid {
        out.push_str(sgr);
        for &dark in row {
            out.push_str(if dark { "##" } else { "  " });
        }
        out.push_str(SGR_RESET);
        out.push('\n');
    }
    out.push_str("This QR is your invite - a live credential until used or expired.\n");
    out
}

/// Strip ANSI CSI SGR escape sequences (`ESC [ ... m`) from a terminal line.
fn strip_ansi_sgr(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for esc in chars.by_ref() {
                if esc == 'm' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Reconstruct a QR module grid from CLI half-block terminal stderr output (`█`, `▀`, `▄`, ` `).
fn parse_half_block_terminal_to_grid(terminal_output: &str) -> Vec<Vec<bool>> {
    let mut qr_lines: Vec<Vec<char>> = Vec::new();
    for raw_line in terminal_output.lines() {
        let clean = strip_ansi_sgr(raw_line);
        if clean.is_empty() {
            continue;
        }
        let is_qr_line = clean
            .chars()
            .all(|c| matches!(c, '\u{2588}' | '\u{2580}' | '\u{2584}' | ' '))
            && clean.len() >= 21;
        if is_qr_line {
            qr_lines.push(clean.chars().collect());
        }
    }
    assert!(!qr_lines.is_empty(), "expected half-block QR lines in terminal output");
    let width = qr_lines[0].len();
    assert!(
        qr_lines.iter().all(|l| l.len() == width),
        "all half-block QR lines must have uniform width"
    );
    let mut grid = Vec::with_capacity(qr_lines.len() * 2);
    for line in &qr_lines {
        let mut top_row = Vec::with_capacity(width);
        let mut bottom_row = Vec::with_capacity(width);
        for &ch in line {
            let (top, bottom) = match ch {
                '\u{2588}' => (true, true),
                '\u{2580}' => (true, false),
                '\u{2584}' => (false, true),
                ' ' => (false, false),
                other => panic!("unexpected QR char: {other:?}"),
            };
            top_row.push(top);
            bottom_row.push(bottom);
        }
        grid.push(top_row);
        grid.push(bottom_row);
    }
    // Half-block packing pads an odd-height grid with a light trailing row; trim back to square.
    while grid.len() > width && grid.last().is_some_and(|row| row.iter().all(|&m| !m)) {
        grid.pop();
    }
    grid
}

/// Reconstruct a QR module grid from CLI `--qr=ascii` double-width (`##` / `  `) output.
fn parse_ascii_terminal_to_grid(terminal_output: &str) -> Vec<Vec<bool>> {
    let mut grid = Vec::new();
    for raw_line in terminal_output.lines() {
        let clean = strip_ansi_sgr(raw_line);
        if clean.len() < 42 || !clean.len().is_multiple_of(2) {
            continue;
        }
        if !clean.bytes().all(|b| b == b'#' || b == b' ') {
            continue;
        }
        let bytes = clean.as_bytes();
        let mut row = Vec::with_capacity(bytes.len() / 2);
        let mut ok = true;
        for pair in bytes.chunks_exact(2) {
            match pair {
                b"##" => row.push(true),
                b"  " => row.push(false),
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            grid.push(row);
        }
    }
    assert!(!grid.is_empty(), "expected ASCII QR lines in terminal output");
    grid
}

fn rasterize_grid_to_png(grid: &[Vec<bool>], cell_w: u32, cell_h: u32, invert: bool) -> Vec<u8> {
    let rows = grid.len() as u32;
    let cols = grid[0].len() as u32;
    let mut img = GrayImage::new(cols * cell_w, rows * cell_h);
    let dark = if invert { 245u8 } else { 15u8 };
    let light = if invert { 20u8 } else { 250u8 };
    for (my, row) in grid.iter().enumerate() {
        for (mx, &is_dark) in row.iter().enumerate() {
            let val = if is_dark { dark } else { light };
            for dy in 0..cell_h {
                for dx in 0..cell_w {
                    img.put_pixel(
                        (mx as u32) * cell_w + dx,
                        (my as u32) * cell_h + dy,
                        Luma([val]),
                    );
                }
            }
        }
    }
    encode_png(&DynamicImage::ImageLuma8(img))
}

#[test]
fn reconstructs_and_decodes_cli_terminal_half_block_and_ascii_output_for_every_fixture() {
    let _pool_lock = lock_decode_pool();
    for &name in FIXTURES {
        let (_, png_bytes, expected_link) = load_fixture(name);
        let original_grid = extract_cli_module_grid(&png_bytes);

        // 1. Unicode half-block terminal output with explicit black-on-white SGR (\x1b[30;107m).
        let half_block_text = render_cli_half_block_terminal(&original_grid, "\x1b[30;107m");
        let rebuilt_grid = parse_half_block_terminal_to_grid(&half_block_text);
        assert_eq!(
            rebuilt_grid, original_grid,
            "{name}: half-block terminal reconstruction must reproduce the exact module matrix"
        );

        // Square terminal pixels (6x6 px/module).
        let square_png = rasterize_grid_to_png(&rebuilt_grid, 6, 6, false);
        assert_matches_link(
            &format!("{name}/terminal-half-block-square"),
            decode_qr_image_bytes_with_options(&square_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
            &expected_link,
        );

        // Realistic slightly tall terminal glyph aspect ratio (6x7 px/module) + dark-inverted
        // uncolored terminal screenshot (e.g. forced --qr under NO_COLOR on dark background).
        let terminal_cell_png = rasterize_grid_to_png(&rebuilt_grid, 6, 7, true);
        assert_matches_link(
            &format!("{name}/terminal-half-block-inverted-6x7"),
            decode_qr_image_bytes_with_options(&terminal_cell_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
            &expected_link,
        );

        // 2. ASCII double-width (`##` / `  `) terminal output with basic SGR (\x1b[30;47m).
        let ascii_text = render_cli_ascii_terminal(&original_grid, "\x1b[30;47m");
        let rebuilt_ascii = parse_ascii_terminal_to_grid(&ascii_text);
        assert_eq!(
            rebuilt_ascii, original_grid,
            "{name}: ASCII terminal reconstruction must reproduce the exact module matrix"
        );
        let ascii_png = rasterize_grid_to_png(&rebuilt_ascii, 6, 6, false);
        assert_matches_link(
            &format!("{name}/terminal-ascii"),
            decode_qr_image_bytes_with_options(&ascii_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
            &expected_link,
        );
    }
}

/// Build a small PNG tiled densely with 7×7 QR finder-like squares (4 px/module = 28×28 tile on a
/// 32×32 pitch) that triggers pathological candidate explosion inside `rqrr::detect_grids()`.
fn build_pathological_finder_pattern_png(size: u32) -> Vec<u8> {
    let mut img = GrayImage::from_pixel(size, size, Luma([255u8]));
    let cell = 4u32;
    let pitch = 8 * cell; // 7-module finder + 1-module white separator
    for ty in (0..size).step_by(pitch as usize) {
        for tx in (0..size).step_by(pitch as usize) {
            for my in 0..7u32 {
                for mx in 0..7u32 {
                    let is_dark = my == 0
                        || my == 6
                        || mx == 0
                        || mx == 6
                        || ((2..=4).contains(&my) && (2..=4).contains(&mx));
                    if !is_dark {
                        continue;
                    }
                    for dy in 0..cell {
                        for dx in 0..cell {
                            let x = tx + mx * cell + dx;
                            let y = ty + my * cell + dy;
                            if x < size && y < size {
                                img.put_pixel(x, y, Luma([0u8]));
                            }
                        }
                    }
                }
            }
        }
    }
    encode_png(&DynamicImage::ImageLuma8(img))
}

#[test]
fn nonzero_deadline_bounds_pathological_finder_pattern_image_and_cancellation_stops_promptly() {
    let _pool_lock = lock_decode_pool();
    assert_eq!(active_decode_workers(), 0);

    let pathological = build_pathological_finder_pattern_png(1_280);
    assert!(
        pathological.len() < 100 * 1024,
        "pathological PNG should be compact, got {} bytes",
        pathological.len()
    );

    let budget = Duration::from_millis(120);
    // Run 8 consecutive pathological timeouts (matching MAX_CONCURRENT_DECODE_WORKERS = 8):
    // prove EVERY timed-out worker actually exits cleanly (slot count back to 0) within 1 s
    // instead of lingering and saturating the pool.
    for round in 0..8 {
        let started = Instant::now();
        let err = decode_qr_image_bytes_with_options(&pathological, budget, FIXTURE_NOW)
            .expect_err("pathological 1280x1280 finder-pattern image must time out within nonzero deadline");
        let elapsed = started.elapsed();

        assert_eq!(err, QrImageError::TimedOut, "round {round}");
        assert!(
            elapsed < Duration::from_secs(2),
            "round {round}: caller must receive TimedOut promptly near budget ({budget:?}), took {elapsed:?}"
        );
        let drain = wait_for_workers_to_drain(Duration::from_secs(1));
        assert_eq!(
            active_decode_workers(),
            0,
            "round {round}: timed-out worker must exit promptly (waited {drain:?})"
        );
    }

    // Prove the 8-worker pool drained cleanly (not exhausted by the 8 timed-out pathological
    // workers above) by immediately decoding a real QR fixture cleanly.
    let (_, minimal_png, minimal_link) = load_fixture("minimal");
    assert_matches_link(
        "post-pathological-pool-healthy",
        decode_qr_image_bytes_with_options(&minimal_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
        &minimal_link,
    );
    assert_eq!(active_decode_workers(), 0);

    // Pre-cancelled flag must abort immediately without invoking fallback.
    let cancel = Arc::new(AtomicBool::new(true));
    let fallback_calls = Arc::new(AtomicUsize::new(0));
    let fallback_calls_w = fallback_calls.clone();
    let link_for_cancel = minimal_link.clone();
    let err = decode_qr_image_bytes_cancellable(
        &minimal_png,
        DEFAULT_DECODE_BUDGET,
        FIXTURE_NOW,
        cancel,
        Some(move |_: &[u8], _, _: &AtomicBool| {
            fallback_calls_w.fetch_add(1, Ordering::SeqCst);
            Ok(vec![link_for_cancel])
        }),
    )
    .expect_err("pre-cancelled decode must abort as TimedOut");
    assert_eq!(err, QrImageError::TimedOut);
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);
    assert_eq!(active_decode_workers(), 0);
}

#[test]
fn draining_worker_blocks_new_imports_until_exit_without_piling_up_slots() {
    let _pool_lock = lock_decode_pool();
    assert_eq!(active_decode_workers(), 0);
    assert!(!has_draining_decode_worker());

    let (minimal_path, minimal_png, minimal_link) = load_fixture("minimal");
    let blank = encode_png(&DynamicImage::ImageLuma8(GrayImage::from_pixel(
        64,
        64,
        Luma([240]),
    )));

    // Trigger a timed-out import whose fallback worker continues draining for ~300 ms.
    let err = decode_qr_image_bytes_with_fallback(
        &blank,
        Duration::from_millis(80),
        FIXTURE_NOW,
        Some(|_: &[u8], _: Duration, _: &AtomicBool| {
            thread::sleep(Duration::from_millis(320));
            Ok(Vec::new())
        }),
    )
    .expect_err("slow import must time out at budget");
    assert_eq!(err, QrImageError::TimedOut);
    assert_eq!(active_decode_workers(), 1);
    assert!(has_draining_decode_worker());

    // While the previous worker is draining, both byte and file imports MUST immediately report
    // `PreviousDecodeStillFinishing` ("Still finishing the previous image...") instead of
    // spawning additional workers.
    let t_bytes = Instant::now();
    let bytes_busy = decode_qr_image_bytes_with_options(&minimal_png, DEFAULT_DECODE_BUDGET, FIXTURE_NOW)
        .expect_err("bytes import during drain must report PreviousDecodeStillFinishing");
    assert_eq!(bytes_busy, QrImageError::PreviousDecodeStillFinishing);
    assert!(
        bytes_busy
            .message()
            .to_ascii_lowercase()
            .contains("still finishing the previous image")
    );
    assert!(t_bytes.elapsed() < Duration::from_millis(50));
    assert_eq!(active_decode_workers(), 1);

    let t_file = Instant::now();
    let file_busy = decode_qr_image_file_with_options(&minimal_path, DEFAULT_DECODE_BUDGET, FIXTURE_NOW)
        .expect_err("file import during drain must report PreviousDecodeStillFinishing");
    assert_eq!(file_busy, QrImageError::PreviousDecodeStillFinishing);
    assert!(t_file.elapsed() < Duration::from_millis(50));
    assert_eq!(active_decode_workers(), 1);

    // Once the draining worker exits, slot count returns to 0 and valid imports succeed again.
    let drain = wait_for_workers_to_drain(Duration::from_secs(1));
    assert_eq!(
        active_decode_workers(),
        0,
        "draining worker must exit and release its slot (waited {drain:?})"
    );
    assert!(!has_draining_decode_worker());

    assert_matches_link(
        "post-drain-readmitted",
        decode_qr_image_bytes_with_options(&minimal_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
        &minimal_link,
    );
    assert_eq!(active_decode_workers(), 0);
}

#[test]
fn large_rgba_desktop_screenshot_decodes_via_downscale_first_and_in_place_alpha_compositing() {
    let _pool_lock = lock_decode_pool();
    let (_, minimal_png, minimal_link) = load_fixture("minimal");
    let qr_gray = image::load_from_memory(&minimal_png).unwrap().to_luma8();
    let (qw, qh) = qr_gray.dimensions();

    // 2560×1440 RGBA8 screenshot (> 2048 long edge) with transparent background composited over
    // white and the QR code placed off-center.
    let mut canvas = RgbaImage::from_pixel(2_560, 1_440, Rgba([0, 0, 0, 0]));
    for y in 0..qh {
        for x in 0..qw {
            let luma = qr_gray.get_pixel(x, y).0[0];
            let px = if luma > 127 {
                Rgba([255, 255, 255, 255])
            } else {
                Rgba([0, 0, 0, 255])
            };
            canvas.put_pixel(1_000 + x, 420 + y, px);
        }
    }
    let screenshot_png = encode_png(&DynamicImage::ImageRgba8(canvas));
    assert_matches_link(
        "2560x1440-rgba-screenshot",
        decode_qr_image_bytes_with_options(&screenshot_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
        &minimal_link,
    );
}

#[cfg(unix)]
#[test]
fn fifo_named_pipe_is_rejected_as_not_a_file_without_blocking() {
    let _pool_lock = lock_decode_pool();
    let tmp = std::env::temp_dir().join(format!("angelos-qr-fifo-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let fifo = tmp.join("named.pipe");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("run mkfifo");
    assert!(status.success(), "mkfifo failed");

    let started = Instant::now();
    let err = decode_qr_image_file_with_options(&fifo, Duration::from_secs(2), FIXTURE_NOW)
        .expect_err("FIFO must be rejected as NotAFile");
    let elapsed = started.elapsed();

    let _ = fs::remove_dir_all(&tmp);
    assert_eq!(err, QrImageError::NotAFile);
    assert!(
        elapsed < Duration::from_millis(500),
        "FIFO rejection must not block on open(), took {elapsed:?}"
    );
}

#[test]
fn rejects_all_disallowed_formats_by_magic_bytes_ignoring_extensions_and_never_starts_worker() {
    let _pool_lock = lock_decode_pool();
    assert_eq!(active_decode_workers(), 0);

    let (_, minimal_png, minimal_link) = load_fixture("minimal");
    let qr_img = image::load_from_memory(&minimal_png).expect("load minimal fixture PNG");

    let encode_format = |fmt: ImageFormat| -> Vec<u8> {
        let mut out = Vec::new();
        qr_img
            .to_rgba8()
            .write_to(&mut Cursor::new(&mut out), fmt)
            .unwrap_or_else(|e| panic!("encode {fmt:?}: {e}"));
        out
    };

    let webp_qr = encode_format(ImageFormat::WebP);
    let gif_qr = encode_format(ImageFormat::Gif);
    let tiff_qr = encode_format(ImageFormat::Tiff);
    let bmp_qr = encode_format(ImageFormat::Bmp);
    let jpeg_qr = encode_jpeg(&qr_img);

    // Crafted WebP: VP8X header advertises 1×1 canvas, inner lossy VP8 frame claims 5000×5000.
    let mut crafted_webp = Vec::new();
    let vp8x = [0u8; 10];
    let mut vp8 = vec![0x10, 0x00, 0x00, 0x9d, 0x01, 0x2a];
    vp8.extend_from_slice(&5_000u16.to_le_bytes());
    vp8.extend_from_slice(&5_000u16.to_le_bytes());
    vp8.extend_from_slice(&[0u8; 6]);
    let riff_len = (4 + 8 + vp8x.len() + 8 + vp8.len()) as u32;
    crafted_webp.extend_from_slice(b"RIFF");
    crafted_webp.extend_from_slice(&riff_len.to_le_bytes());
    crafted_webp.extend_from_slice(b"WEBP");
    crafted_webp.extend_from_slice(b"VP8X");
    crafted_webp.extend_from_slice(&(vp8x.len() as u32).to_le_bytes());
    crafted_webp.extend_from_slice(&vp8x);
    crafted_webp.extend_from_slice(b"VP8 ");
    crafted_webp.extend_from_slice(&(vp8.len() as u32).to_le_bytes());
    crafted_webp.extend_from_slice(&vp8);

    let disallowed_cases: Vec<(&str, Vec<u8>)> = vec![
        ("valid WebP QR", webp_qr),
        ("crafted VP8X 1x1 + 5000x5000 WebP", crafted_webp),
        ("valid GIF QR", gif_qr),
        ("GIF87a header", b"GIF87a\x01\x00\x01\x00\x00\x00\x00;".to_vec()),
        ("valid TIFF QR", tiff_qr),
        ("big-endian TIFF header", b"MM\x00*\x00\x00\x00\x08\x00\x00".to_vec()),
        ("valid BMP QR", bmp_qr),
        ("HEIC container", b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic".to_vec()),
        ("SVG document", b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>".to_vec()),
        ("ICO container", b"\x00\x00\x01\x00\x01\x00\x10\x10\x00\x00".to_vec()),
        ("PDF document", b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec()),
        ("plain text", b"hermes-p2p://pair?code=not-an-image".to_vec()),
        ("empty bytes", Vec::new()),
    ];

    let tmp = std::env::temp_dir().join(format!("angelos-qr-format-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    for (idx, (label, bytes)) in disallowed_cases.iter().enumerate() {
        // 1. In-memory bytes: rejected instantly with zero workers started and zero fallback calls.
        let started_before = decode_workers_started();
        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let fallback_calls_w = fallback_calls.clone();
        let t0 = Instant::now();
        let err = decode_qr_image_bytes_with_fallback(
            bytes,
            DEFAULT_DECODE_BUDGET,
            FIXTURE_NOW,
            Some(move |_: &[u8], _, _: &AtomicBool| {
                fallback_calls_w.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            }),
        )
        .expect_err("disallowed format must be rejected");
        let elapsed = t0.elapsed();
        assert_eq!(err, QrImageError::UnsupportedFormat, "{label}");
        assert_eq!(err.message(), "Use a PNG or JPEG screenshot.", "{label}");
        assert_eq!(
            decode_workers_started(),
            started_before,
            "{label}: must not start any decode worker"
        );
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 0, "{label}");
        assert_eq!(active_decode_workers(), 0, "{label}");
        assert!(
            elapsed < Duration::from_millis(50),
            "{label}: rejection must be instant, took {elapsed:?}"
        );

        // 2. On disk disguised with a lying `.png` or `.jpg` extension: still rejected by magic.
        let fake_ext = if idx % 2 == 0 { "png" } else { "jpg" };
        let disguised = tmp.join(format!("disguised-{idx}.{fake_ext}"));
        fs::write(&disguised, bytes).unwrap();
        let file_fb_calls = Arc::new(AtomicUsize::new(0));
        let file_fb_calls_w = file_fb_calls.clone();
        let file_err = decode_qr_image_file_with_fallback(
            &disguised,
            DEFAULT_DECODE_BUDGET,
            FIXTURE_NOW,
            Some(move |_: &[u8], _, _: &AtomicBool| {
                file_fb_calls_w.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            }),
        )
        .expect_err("disguised disallowed file must be rejected");
        assert_eq!(file_err, QrImageError::UnsupportedFormat, "{label} (file .{fake_ext})");
        assert_eq!(file_err.message(), "Use a PNG or JPEG screenshot.", "{label}");
        assert_eq!(file_fb_calls.load(Ordering::SeqCst), 0, "{label}");
        assert_eq!(active_decode_workers(), 0, "{label}");
    }

    // 3. Valid PNG and JPEG bytes disguised with non-PNG/JPEG (or missing) file extensions MUST
    //    still decode cleanly — proving sniffing relies strictly on magic bytes, never extensions.
    for (filename, bytes) in [
        ("real-png-named.webp", &minimal_png),
        ("real-jpeg-named.tiff", &jpeg_qr),
        ("real-png-no-extension", &minimal_png),
    ] {
        let path = tmp.join(filename);
        fs::write(&path, bytes).unwrap();
        assert_matches_link(
            filename,
            decode_qr_image_file_with_options(&path, TEST_DECODE_BUDGET, FIXTURE_NOW),
            &minimal_link,
        );
    }

    let _ = fs::remove_dir_all(&tmp);
    assert_eq!(active_decode_workers(), 0);
}

/// Build a valid RFC 1950 + RFC 1951 dynamic-Huffman zlib stream expanding to `uncompressed_len`
/// zero bytes (~305 KiB for 300 MiB) in < 1 ms without allocating the decompressed payload.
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
    bw.put(1, 1);
    bw.put(2, 2);
    bw.put(286 - 257, 5);
    bw.put(0, 5);
    bw.put(18 - 4, 4);
    for l in [0u64, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 2] {
        bw.put(l, 3);
    }
    bw.put(0b11, 2);
    bw.put(0, 1);
    bw.put(138 - 11, 7);
    bw.put(0, 1);
    bw.put(117 - 11, 7);
    bw.put(0b11, 2);
    bw.put(0, 1);
    bw.put(28 - 11, 7);
    bw.put(0b01, 2);
    bw.put(0b01, 2);

    bw.put(0b01, 2);
    let rem = uncompressed_len - 1;
    let repeats = rem / 258;
    let tail = rem % 258;
    bw.put_zero_bits(repeats * 2);
    for _ in 0..tail {
        bw.put(0b01, 2);
    }
    bw.put(0b11, 2);
    bw.flush();
    let adler32 = (((uncompressed_len % 65_521) as u32) << 16) | 1;
    bw.out.extend_from_slice(&adler32.to_be_bytes());
    bw.out
}

fn inject_png_chunk_after_ihdr(png: &[u8], chunk_type: [u8; 4], payload: &[u8]) -> Vec<u8> {
    assert!(png.len() >= 33 && &png[12..16] == b"IHDR");
    let mut out = Vec::with_capacity(png.len() + 12 + payload.len());
    out.extend_from_slice(&png[..33]);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(payload);
    let mut crc_input = Vec::with_capacity(4 + payload.len());
    crc_input.extend_from_slice(&chunk_type);
    crc_input.extend_from_slice(payload);
    out.extend_from_slice(&crc32_ieee(&crc_input).to_be_bytes());
    out.extend_from_slice(&png[33..]);
    out
}

#[test]
fn real_qr_png_with_300mib_iccp_and_ztxt_chunks_decodes_within_budget_without_preflight_work() {
    let _pool_lock = lock_decode_pool();
    assert_eq!(active_decode_workers(), 0);

    let (_, minimal_png, minimal_link) = load_fixture("minimal");
    let z300 = build_zero_zlib_stream(300 * 1024 * 1024);

    let mut iccp_payload = b"profile\0\x00".to_vec();
    iccp_payload.extend_from_slice(&z300);
    let mut ztxt_payload = b"Comment\0\x00".to_vec();
    ztxt_payload.extend_from_slice(&z300);

    let with_iccp = inject_png_chunk_after_ihdr(&minimal_png, *b"iCCP", &iccp_payload);
    let with_both = inject_png_chunk_after_ihdr(&with_iccp, *b"zTXt", &ztxt_payload);

    // Pre-cancelled decode does zero work outside the worker slot.
    let started_before = decode_workers_started();
    let t0 = Instant::now();
    let err = decode_qr_image_bytes_cancellable(
        &with_both,
        DEFAULT_DECODE_BUDGET,
        FIXTURE_NOW,
        Arc::new(AtomicBool::new(true)),
        None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
    )
    .unwrap_err();
    assert_eq!(err, QrImageError::TimedOut);
    assert_eq!(decode_workers_started(), started_before);
    assert!(t0.elapsed() < Duration::from_millis(20));

    // Real decode skips both 300 MiB ancillary chunks and decodes the Hermes QR cleanly.
    let t0 = Instant::now();
    assert_matches_link(
        "minimal-with-300mib-iccp+ztxt",
        decode_qr_image_bytes_with_options(&with_both, Duration::from_secs(2), FIXTURE_NOW),
        &minimal_link,
    );
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "QR PNG with 300 MiB iCCP+zTXt chunks must decode promptly, took {:?}",
        t0.elapsed()
    );
    assert_eq!(active_decode_workers(), 0);
}

#[test]
fn user_initiated_replace_while_decoding_succeeds_across_bytes_file_and_tiff_paths() {
    let _pool_lock = lock_decode_pool();
    assert_eq!(active_decode_workers(), 0);

    let (minimal_path, minimal_png, minimal_link) = load_fixture("minimal");
    let (_, bootstrap_png, bootstrap_link) = load_fixture("bootstrap");
    let blank = encode_png(&DynamicImage::ImageLuma8(GrayImage::from_pixel(
        32,
        32,
        Luma([240]),
    )));
    let fake_tiff = b"II*\x00\x08\x00\x00\x00".to_vec();

    // Helper that starts an active slow decode (holding a worker slot until `release` is set),
    // waits until the worker is running, cancels it, and confirms its caller has marked the slot
    // draining while the worker is still active.
    let start_and_cancel_active = |blank_bytes: Vec<u8>| {
        let entered = Arc::new(AtomicBool::new(false));
        let entered_w = entered.clone();
        let release = Arc::new(AtomicBool::new(false));
        let release_w = release.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_t = cancel.clone();

        let handle = thread::spawn(move || {
            decode_qr_image_bytes_cancellable(
                &blank_bytes,
                Duration::from_secs(5),
                FIXTURE_NOW,
                cancel_t,
                Some(move |_: &[u8], _: Duration, _: &AtomicBool| {
                    entered_w.store(true, Ordering::Release);
                    let limit = Instant::now() + Duration::from_secs(2);
                    while !release_w.load(Ordering::Acquire) && Instant::now() < limit {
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
        assert!(entered.load(Ordering::Acquire));

        // Cancel BEFORE checking the drain gate (matching Settings::p2p_run_image_decode).
        cancel.store(true, Ordering::Release);
        assert_eq!(handle.join().unwrap().unwrap_err(), QrImageError::TimedOut);
        assert_eq!(active_decode_workers(), 1);
        assert!(has_draining_decode_worker());
        assert!(!has_draining_decode_worker_excluding(Some(&cancel)));
        (cancel, release)
    };

    // 1. Replace active decode with pasted PNG bytes -> decodes immediately.
    let (cancel_1, release_1) = start_and_cancel_active(blank.clone());
    assert_matches_link(
        "replace-bytes",
        decode_qr_image_bytes_replacing(
            &bootstrap_png,
            TEST_DECODE_BUDGET,
            FIXTURE_NOW,
            Arc::new(AtomicBool::new(false)),
            Some(cancel_1.clone()),
            None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
        ),
        &bootstrap_link,
    );
    // Unrelated import while cancelled worker is still finishing still sees drain gate.
    assert_eq!(
        decode_qr_image_bytes_with_options(&minimal_png, DEFAULT_DECODE_BUDGET, FIXTURE_NOW)
            .unwrap_err(),
        QrImageError::PreviousDecodeStillFinishing
    );
    release_1.store(true, Ordering::Release);
    wait_for_workers_to_drain(Duration::from_secs(1));
    assert_eq!(active_decode_workers(), 0);

    // 2. Replace active decode with dropped/chosen file -> decodes immediately.
    let (cancel_2, release_2) = start_and_cancel_active(blank.clone());
    assert_matches_link(
        "replace-file",
        decode_qr_image_file_replacing(
            &minimal_path,
            TEST_DECODE_BUDGET,
            FIXTURE_NOW,
            Arc::new(AtomicBool::new(false)),
            Some(cancel_2.clone()),
            None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
        ),
        &minimal_link,
    );
    release_2.store(true, Ordering::Release);
    wait_for_workers_to_drain(Duration::from_secs(1));
    assert_eq!(active_decode_workers(), 0);

    // 3. Replace active decode with macOS clipboard TIFF conversion -> decodes immediately.
    let (cancel_3, release_3) = start_and_cancel_active(blank);
    let png_for_tiff = minimal_png.clone();
    assert_matches_link(
        "replace-clipboard-tiff",
        decode_qr_clipboard_tiff_replacing(
            &fake_tiff,
            TEST_DECODE_BUDGET,
            FIXTURE_NOW,
            Arc::new(AtomicBool::new(false)),
            Some(cancel_3),
            move |_, _, _| Ok(png_for_tiff),
            None::<fn(&[u8], Duration, &AtomicBool) -> Result<Vec<String>, FallbackError>>,
        ),
        &minimal_link,
    );
    release_3.store(true, Ordering::Release);
    wait_for_workers_to_drain(Duration::from_secs(1));
    assert_eq!(active_decode_workers(), 0);
    assert!(!has_draining_decode_worker());
}

#[test]
fn text_paste_or_typing_during_image_decode_cancels_worker_and_bumps_generation() {
    let _pool_lock = lock_decode_pool();
    assert_eq!(active_decode_workers(), 0);

    let (_, _, link_a) = load_fixture("minimal");
    let (_, _, link_b) = load_fixture("bootstrap");
    let parsed_a = parse_p2p_pair_link_at(link_a, FIXTURE_NOW).unwrap();
    let parsed_b = parse_p2p_pair_link_at(link_b, FIXTURE_NOW).unwrap();
    let key_a = ActiveInviteKey::of(&parsed_a);
    let key_b = ActiveInviteKey::of(&parsed_b);

    // 1. Exhaustive verification of which text-edit and route decisions cancel an active decode.
    for cancels in [
        InviteEditDecision::LoadManual,
        InviteEditDecision::DuplicateKeepCurrent,
        InviteEditDecision::PromptReplaceKeepCurrent,
        InviteEditDecision::ShowManualError,
        InviteEditDecision::ShowErrorKeepCurrent,
    ] {
        assert!(
            cancels.cancels_active_image_decode(),
            "{cancels:?} must cancel any running image decode"
        );
    }
    for keeps in [
        InviteEditDecision::IgnoreNonTextEvent,
        InviteEditDecision::ClearManual,
        InviteEditDecision::KeepLoadedIndependent,
    ] {
        assert!(
            !keeps.cancels_active_image_decode(),
            "{keeps:?} must not cancel an unrelated image decode"
        );
    }
    for cancels in [
        RouteDecision::Load,
        RouteDecision::DuplicateNoOp,
        RouteDecision::PromptReplace,
    ] {
        assert!(
            cancels.cancels_active_image_decode(),
            "{cancels:?} must cancel any running image decode"
        );
    }
    for keeps in [
        RouteDecision::BusyNotice(BUSY_PAIRING_NOTICE),
        RouteDecision::DeferWhileBusy(BUSY_SETTINGS_NOTICE),
        RouteDecision::ErrorNoticeWithoutReplacing,
    ] {
        assert!(
            !keeps.cancels_active_image_decode(),
            "{keeps:?} must not cancel an image decode"
        );
    }

    // 2. End-to-end simulation of Claude 3: an invite A is already loaded, an image decode is
    //    running in a worker thread, and the user pastes a different valid invite B as text.
    //    Both `decide_route` (Paste button / protected ⌘V) and `decide_invite_field_edit`
    //    (typing/pasting in the invite field) prompt replacement AND cancel the running decode,
    //    bumping its generation so the late image result cannot overwrite the replacement prompt.
    let blank = encode_png(&DynamicImage::ImageLuma8(GrayImage::from_pixel(
        32,
        32,
        Luma([240]),
    )));
    let mut guard = ImageDecodeGuard::new();
    let form_id = guard.next_form_id();
    let mut active = ActiveImageDecode::new();
    assert!(!active.is_active());
    assert_eq!(active.generation(), 0);

    let (ticket_1, cancel_1) = active.start(&mut guard, form_id);
    assert!(active.is_active());
    let gen_after_start = active.generation();
    assert_eq!(gen_after_start, 1);

    let entered = Arc::new(AtomicBool::new(false));
    let entered_w = entered.clone();
    let blank_for_worker = blank.clone();
    let cancel_for_worker = cancel_1.clone();
    let handle = thread::spawn(move || {
        decode_qr_image_bytes_cancellable(
            &blank_for_worker,
            Duration::from_secs(5),
            FIXTURE_NOW,
            cancel_for_worker,
            Some(move |_: &[u8], _: Duration, cancel: &AtomicBool| {
                entered_w.store(true, Ordering::Release);
                let limit = Instant::now() + Duration::from_secs(2);
                while !cancel.load(Ordering::Acquire) && Instant::now() < limit {
                    thread::sleep(Duration::from_millis(5));
                }
                if cancel.load(Ordering::Acquire) {
                    Err(FallbackError::TimedOut)
                } else {
                    Ok(Vec::new())
                }
            }),
        )
    });

    let wait_start = Instant::now();
    while !entered.load(Ordering::Acquire) && wait_start.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(2));
    }
    assert!(entered.load(Ordering::Acquire));
    assert_eq!(active_decode_workers(), 1);

    // Pasting invite B while invite A is loaded -> PromptReplace -> cancels running decode!
    let route = decide_route(FormOccupancy::HasValidInvite(&key_a), true, Some(&key_b));
    assert_eq!(route, RouteDecision::PromptReplace);
    assert!(route.cancels_active_image_decode());
    let field_edit = decide_invite_field_edit(true, true, Some(&key_a), false, Some(&key_b));
    assert_eq!(field_edit, InviteEditDecision::PromptReplaceKeepCurrent);
    assert!(field_edit.cancels_active_image_decode());

    assert!(active.cancel(), "text paste must cancel the running image decode");
    assert!(!active.is_active());
    assert!(cancel_1.load(Ordering::Acquire));
    assert_eq!(
        active.generation(),
        gen_after_start + 1,
        "cancelling must bump the decode generation"
    );

    // Worker aborts promptly on cancellation and drains to 0.
    let worker_res = handle.join().expect("decode worker thread");
    assert_eq!(worker_res.unwrap_err(), QrImageError::TimedOut);
    wait_for_workers_to_drain(Duration::from_secs(1));
    assert_eq!(active_decode_workers(), 0);

    // Late UI completion carrying `ticket_1` is rejected and cannot overwrite the prompt.
    assert!(!active.take_if_matches(form_id, ticket_1));

    // 3. Starting another decode, ignoring a non-text click event keeps it active, then loading
    //    pasted/typed text (`LoadManual`) cancels it and bumps generation again.
    let (ticket_2, cancel_2) = active.start(&mut guard, form_id);
    assert!(active.is_active());
    let gen_2 = active.generation();
    let click = decide_invite_field_edit(false, false, None, true, None);
    assert_eq!(click, InviteEditDecision::IgnoreNonTextEvent);
    assert!(!click.cancels_active_image_decode());
    assert!(active.is_active());
    assert!(!cancel_2.load(Ordering::Acquire));

    let load = decide_invite_field_edit(true, false, None, false, Some(&key_a));
    assert_eq!(load, InviteEditDecision::LoadManual);
    assert!(load.cancels_active_image_decode());
    assert!(active.cancel());
    assert!(cancel_2.load(Ordering::Acquire));
    assert_eq!(active.generation(), gen_2 + 1);
    assert!(!active.take_if_matches(form_id, ticket_2));

    // 4. Uncancelled decode completes and matches exactly once.
    let (ticket_3, _cancel_3) = active.start(&mut guard, form_id);
    assert!(active.take_if_matches(form_id, ticket_3));
    assert!(!active.is_active());
    assert!(!active.take_if_matches(form_id, ticket_3));
}

#[test]
fn p2p_paste_focus_policy_restricts_image_path_to_form_or_no_text_field_and_reads_in_one_sequence()
{
    let _pool_lock = lock_decode_pool();
    assert_eq!(active_decode_workers(), 0);

    // 1. Focus policy matrix (Claude 4): image path applies ONLY when the P2P form itself has
    //    focus or no text field is focused. Whenever name/operator or invite text field has focus,
    //    ⌘V stays strictly text-only even if an image is also on the pasteboard.
    for has_active_invite in [false, true] {
        // Name or operator field focused -> OtherTextField, NEVER image path.
        let other = decide_p2p_paste_target(false, true, has_active_invite);
        assert_eq!(other, P2pPasteTarget::OtherTextField);
        assert!(!other.allows_image_path());

        // Invite field focused -> InviteFieldText / InviteFieldProtectedText, NEVER image path.
        let invite = decide_p2p_paste_target(true, false, has_active_invite);
        assert_eq!(
            invite,
            if has_active_invite {
                P2pPasteTarget::InviteFieldProtectedText
            } else {
                P2pPasteTarget::InviteFieldText
            }
        );
        assert!(!invite.allows_image_path());

        // P2P form itself or no text field focused -> FormImageOrText, image path allowed.
        let form = decide_p2p_paste_target(false, false, has_active_invite);
        assert_eq!(form, P2pPasteTarget::FormImageOrText);
        assert!(form.allows_image_path());
    }

    // 2. Single native read sequence (`read_p2p_pasteboard_from_source`, Codex P2) with real QR
    //    fixtures: decides files vs valid Hermes text vs bounded image vs fallback text in one
    //    read pass without touching GPUI or copying oversized payloads.
    struct FixturePasteboard {
        filenames: Vec<PathBuf>,
        text: Option<(usize, String)>,
        png: Option<(usize, Vec<u8>)>,
        byte_len_calls: AtomicUsize,
        copy_bytes_calls: AtomicUsize,
    }

    impl BoundedPasteboardSource for FixturePasteboard {
        fn has_type(&self, uti: &str) -> bool {
            match uti {
                "NSFilenamesPboardType" => !self.filenames.is_empty(),
                "public.png" => self.png.is_some(),
                _ => false,
            }
        }

        fn read_filenames(&self) -> Vec<PathBuf> {
            self.filenames.clone()
        }

        fn read_text_bounded(&self, max_bytes: usize) -> BoundedPasteboardText {
            let Some((declared, text)) = self.text.as_ref() else {
                return BoundedPasteboardText::None;
            };
            if *declared > max_bytes || text.len() > max_bytes {
                return BoundedPasteboardText::TooLarge;
            }
            BoundedPasteboardText::Text(text.clone())
        }

        fn byte_len(&self, uti: &str) -> Option<usize> {
            self.byte_len_calls.fetch_add(1, Ordering::SeqCst);
            (uti == "public.png")
                .then(|| self.png.as_ref().map(|(len, _)| *len))
                .flatten()
        }

        fn read_header(&self, uti: &str, buf: &mut [u8; 8]) -> usize {
            if uti != "public.png" {
                return 0;
            }
            let Some((_, bytes)) = self.png.as_ref() else {
                return 0;
            };
            let n = bytes.len().min(buf.len());
            buf[..n].copy_from_slice(&bytes[..n]);
            n
        }

        fn copy_bytes(&self, uti: &str) -> Option<Vec<u8>> {
            self.copy_bytes_calls.fetch_add(1, Ordering::SeqCst);
            (uti == "public.png")
                .then(|| self.png.as_ref().map(|(_, bytes)| bytes.clone()))
                .flatten()
        }
    }

    let (_, minimal_png, minimal_link) = load_fixture("minimal");
    let (_, _, bootstrap_link) = load_fixture("bootstrap");

    // Valid Hermes link alongside a 100 MiB PNG: returns text directly with ZERO image reads.
    let pb_valid_text = FixturePasteboard {
        filenames: Vec::new(),
        text: Some((bootstrap_link.len(), bootstrap_link.clone())),
        png: Some((100 * 1024 * 1024, Vec::new())),
        byte_len_calls: AtomicUsize::new(0),
        copy_bytes_calls: AtomicUsize::new(0),
    };
    assert_eq!(
        read_p2p_pasteboard_from_source(&pb_valid_text, MAX_CLIPBOARD_TEXT_BYTES, FIXTURE_NOW),
        P2pPasteboardPayload::Text(bootstrap_link)
    );
    assert_eq!(pb_valid_text.byte_len_calls.load(Ordering::SeqCst), 0);
    assert_eq!(pb_valid_text.copy_bytes_calls.load(Ordering::SeqCst), 0);

    // Non-Hermes text alongside a real QR PNG (form focus): selects PNG and decodes cleanly.
    let pb_mixed = FixturePasteboard {
        filenames: Vec::new(),
        text: Some((16, "QR code alt text".to_owned())),
        png: Some((minimal_png.len(), minimal_png.clone())),
        byte_len_calls: AtomicUsize::new(0),
        copy_bytes_calls: AtomicUsize::new(0),
    };
    let picked = read_p2p_pasteboard_from_source(&pb_mixed, MAX_CLIPBOARD_TEXT_BYTES, FIXTURE_NOW);
    match picked {
        P2pPasteboardPayload::Image(ClipboardImagePick::Allowed {
            format: AllowedQrImageFormat::Png,
            bytes,
        }) => {
            assert_matches_link(
                "single-sequence-mixed-png",
                decode_qr_image_bytes_with_options(&bytes, TEST_DECODE_BUDGET, FIXTURE_NOW),
                &minimal_link,
            );
        }
        other => panic!("expected Image(Allowed(Png)), got {other:?}"),
    }

    // Oversized (> 256 KiB) text alone: returns TextTooLarge with zero image reads.
    let pb_huge_text = FixturePasteboard {
        filenames: Vec::new(),
        text: Some((MAX_CLIPBOARD_TEXT_BYTES + 1, String::new())),
        png: None,
        byte_len_calls: AtomicUsize::new(0),
        copy_bytes_calls: AtomicUsize::new(0),
    };
    assert_eq!(
        read_p2p_pasteboard_from_source(&pb_huge_text, MAX_CLIPBOARD_TEXT_BYTES, FIXTURE_NOW),
        P2pPasteboardPayload::TextTooLarge
    );
    assert_eq!(pb_huge_text.byte_len_calls.load(Ordering::SeqCst), 0);

    // 3. Real QR PNG with eXIf chunk:
    //    - Over 8 MiB -> MetadataTooLarge with clear metadata message (not "dimensions too large").
    //    - Under 8 MiB (4 KiB) -> decodes the QR cleanly.
    let small_exif_png = inject_png_chunk_after_ihdr(&minimal_png, *b"eXIf", &vec![0u8; 4 * 1024]);
    assert_matches_link(
        "minimal-with-small-exif",
        decode_qr_image_bytes_with_options(&small_exif_png, TEST_DECODE_BUDGET, FIXTURE_NOW),
        &minimal_link,
    );

    let big_exif_png =
        inject_png_chunk_after_ihdr(&minimal_png, *b"eXIf", &vec![0u8; 9 * 1024 * 1024]);
    assert!(big_exif_png.len() <= MAX_IMAGE_BYTES);
    let err = decode_qr_image_bytes_with_options(&big_exif_png, TEST_DECODE_BUDGET, FIXTURE_NOW)
        .expect_err("9 MiB eXIf PNG must fail with MetadataTooLarge");
    assert_eq!(err, QrImageError::MetadataTooLarge);
    let msg = err.message();
    assert!(
        msg.contains("metadata") && msg.contains("8 MiB") && !msg.contains("pixels"),
        "expected clear metadata message, got: {msg}"
    );
    assert_eq!(active_decode_workers(), 0);
}
