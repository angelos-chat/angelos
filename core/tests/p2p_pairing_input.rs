//! Golden-vector, secret-redaction, redemption, and fixture tests for `p2p::pairing_input` (D1/D2/D3).

mod support;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hermes_core::p2p::crypto::{base64url_encode_nopad, hex_encode, sha256};
use hermes_core::p2p::framing::{
    encode_control, encode_eof, encode_frame, FrameDecoder, FrameType,
};
use hermes_core::p2p::invite::{encode_invite_code, parse_invite_internal, wrap_invite_payload_json};
use hermes_core::p2p::pairing_input::PAIRING_INPUT_MAX_BYTES;
use hermes_core::{
    parse_p2p_invite_at, parse_p2p_pair_link, parse_p2p_pair_link_at, parse_p2p_pairing_input,
    parse_p2p_pairing_input_at, HermesClient, HermesError, MultiGatewayManager, P2pInboundSink,
    P2pInviteErrorKind, P2pPairingInputError, P2pRedeemListener, P2pRedeemOutcome, P2pRedeemStage,
    P2pTransport, P2pTransportError, SecretStore, SecretStoreError,
};
use serde_json::{json, Value};
use support::temp_dir;

const EXPECTED_LINK_VECTORS_SHA256: &str =
    "9871d43d643f0f2b8b034c636d994df6dec82f2cbc751abc71d83adad029ad39";

const EXPECTED_QR_FIXTURES: &[(&str, &str)] = &[
    (
        "bootstrap.link.txt",
        "986589e46a0a03fc27d6bab2e639ee0550387d234b2f84dc2a6f2eb4257db8ff",
    ),
    (
        "bootstrap.png",
        "4afdeb65ed2791a7a955ba6068c307c0cb6e0d745d9facf2350a649f311872fb",
    ),
    (
        "minimal.link.txt",
        "2e341798dd948b8d1d4f5172b41e4a3686a35be500a4bb7069c7fe8f75123899",
    ),
    (
        "minimal.png",
        "560f5cb8fa203fa7ad6b058981ad143971e1fd3556fe2e82dc18ed1efdbcf11c",
    ),
    (
        "unicode-name.link.txt",
        "e117f4a48c53b24137e56b9336d7d3ce166793d674ab718a59abc5ee79278156",
    ),
    (
        "unicode-name.png",
        "ab13c0f8f6cf39479bc73a2b2c4c683d81961675e5842c8e3205b02dc89b5c38",
    ),
    (
        "version-15.link.txt",
        "a8c136134bc082bbc8c97e04590d0ea813c5b4dfb05097e1400b8e0dd03b32b9",
    ),
    (
        "version-15.png",
        "9449f71e16cc284b7454cb9a7a6b203fa2e14972520fc023ac58eb7b9fbc4fad",
    ),
];

/// Deterministic timestamp before the golden vector expiries (Jan 2030).
const FIXED_NOW_SECS: u64 = 1_800_000_000;

fn local_link_vectors_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("p2p-pairing-link-vectors.json")
}

fn read_env_present(name: &str) -> Result<Option<String>, String> {
    match std::env::var(name) {
        Ok(val) => Ok(Some(val)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!(
            "{name} is set but is not valid UTF-8 (unset it to skip cross-repo vector checks)"
        )),
    }
}

/// Resolve canonical `p2p-pairing-link-vectors.json` from `$HERMES_P2P_REPO`.
/// Any explicitly present `HERMES_P2P_REPO` (even empty or whitespace-only) must resolve to a
/// valid checkout or returns `Err` (never skips, never falls back). Returns `Ok(None)` only when
/// `HERMES_P2P_REPO` is absent.
fn resolve_canonical_link_vectors_path(
    hermes_p2p_repo: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let Some(raw) = hermes_p2p_repo else {
        return Ok(None);
    };
    let dir = raw.trim();
    if dir.is_empty() {
        return Err(
            "HERMES_P2P_REPO is set but empty/whitespace-only (unset it to skip cross-repo vector checks)"
                .to_owned(),
        );
    }
    let candidate = Path::new(dir)
        .join("test")
        .join("p2p-pairing-link-vectors.json");
    if !candidate.is_file() {
        return Err(format!(
            "HERMES_P2P_REPO is set ({dir}) but {} does not exist or is not a regular file",
            candidate.display()
        ));
    }
    Ok(Some(candidate))
}

/// Resolve canonical `test/qr-fixtures` directory from `$HERMES_P2P_REPO`.
/// Applies the same strict explicit-env rule: absent returns `Ok(None)`, while any explicitly
/// present value (empty, whitespace-only, missing, or non-directory) returns `Err`.
fn resolve_canonical_qr_fixtures_dir(
    hermes_p2p_repo: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let Some(raw) = hermes_p2p_repo else {
        return Ok(None);
    };
    let dir = raw.trim();
    if dir.is_empty() {
        return Err(
            "HERMES_P2P_REPO is set but empty/whitespace-only (unset it to skip cross-repo QR fixture checks)"
                .to_owned(),
        );
    }
    let candidate = Path::new(dir).join("test").join("qr-fixtures");
    if !candidate.is_dir() {
        return Err(format!(
            "HERMES_P2P_REPO is set ({dir}) but {} does not exist or is not a directory",
            candidate.display()
        ));
    }
    Ok(Some(candidate))
}

fn trim_outer_ascii_ws(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'))
}

#[test]
fn pairing_link_golden_vectors_match_exactly() {
    let p2p_repo = read_env_present("HERMES_P2P_REPO").unwrap_or_else(|e| panic!("{e}"));
    let canonical =
        resolve_canonical_link_vectors_path(p2p_repo.as_deref()).unwrap_or_else(|e| panic!("{e}"));
    let raw = match canonical {
        Some(path) => std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read canonical link vectors {}: {e}", path.display())),
        None => include_str!("fixtures/p2p-pairing-link-vectors.json").to_owned(),
    };
    let doc: Value = serde_json::from_str(&raw).expect("valid pairing link vectors JSON");
    assert_eq!(doc["version"].as_u64(), Some(1));

    let valid = doc["valid"].as_array().expect("valid array");
    let invalid = doc["invalid"].as_array().expect("invalid array");
    assert!(!valid.is_empty(), "valid vectors must not be empty");
    assert!(!invalid.is_empty(), "invalid vectors must not be empty");

    let mut seen_names = HashSet::new();
    for vec in valid.iter().chain(invalid.iter()) {
        let name = vec["name"].as_str().expect("vector name string");
        assert!(!name.is_empty(), "vector name must not be empty");
        assert!(seen_names.insert(name.to_owned()), "duplicate vector name: {name}");
        assert!(vec["input"].is_string(), "vector {name} input must be string");
    }

    // 1. Every valid vector passes parse_p2p_pairing_input(_at), preview matches raw invite,
    //    Debug redacts canonical_code/secrets, and parse_p2p_pair_link(_at) accepts links only.
    for v in valid {
        let name = v["name"].as_str().unwrap();
        let input = v["input"].as_str().unwrap();
        let want_canonical = v["canonical_code"].as_str().unwrap();
        let want_from_link = v["from_link"].as_bool().unwrap();

        let parsed = parse_p2p_pairing_input_at(input.to_owned(), FIXED_NOW_SECS)
            .unwrap_or_else(|e| panic!("valid vector {name} failed: {e:?}"));
        assert_eq!(parsed.secret.reveal(), want_canonical, "{name}: secret.reveal()");
        assert_eq!(parsed.from_link, want_from_link, "{name}: from_link");

        // Wall-clock wrapper succeeds with the same canonical code and flag.
        let wall = parse_p2p_pairing_input(input.to_owned())
            .unwrap_or_else(|e| panic!("valid vector {name} wall-clock failed: {e:?}"));
        assert_eq!(wall.secret.reveal(), want_canonical, "{name}: wall secret.reveal()");
        assert_eq!(wall.from_link, want_from_link, "{name}: wall from_link");

        // preview(link) == preview(raw code) at the same clock.
        let raw_preview = parse_p2p_invite_at(want_canonical.to_owned(), FIXED_NOW_SECS)
            .unwrap_or_else(|e| panic!("valid vector {name} raw invite failed: {e:?}"));
        assert_eq!(parsed.preview, raw_preview, "{name}: preview(link) != preview(raw)");

        // Debug and Display on P2pPairingInput and P2pInviteSecret must NEVER contain the code or secret `t`.
        let inner = parse_invite_internal(want_canonical).unwrap();
        let t_b64u = base64url_encode_nopad(&inner.secret_t[..]);
        for (label, rendered) in [
            ("parsed Debug", format!("{parsed:?}")),
            ("secret Debug", format!("{:?}", parsed.secret)),
            ("secret Display", format!("{}", parsed.secret)),
        ] {
            assert!(
                rendered.contains("<redacted>"),
                "{name}: {label} should show redaction marker: {rendered}"
            );
            assert!(
                !rendered.contains(want_canonical),
                "{name}: {label} leaked canonical code"
            );
            assert!(
                !rendered.contains(&t_b64u),
                "{name}: {label} leaked invite secret t"
            );
        }

        if want_from_link {
            assert!(
                v.get("link_only_error").is_none(),
                "{name}: valid link vector must not declare link_only_error"
            );
            let link_only = parse_p2p_pair_link_at(input.to_owned(), FIXED_NOW_SECS)
                .unwrap_or_else(|e| panic!("valid link vector {name} failed parse_p2p_pair_link_at: {e:?}"));
            assert_eq!(link_only.secret.reveal(), parsed.secret.reveal(), "{name}: parse_p2p_pair_link_at secret mismatch");
            assert_eq!(link_only.preview, parsed.preview, "{name}: parse_p2p_pair_link_at preview mismatch");
            assert_eq!(link_only.from_link, parsed.from_link, "{name}: parse_p2p_pair_link_at from_link mismatch");

            let link_wall = parse_p2p_pair_link(input.to_owned())
                .unwrap_or_else(|e| panic!("valid link vector {name} failed parse_p2p_pair_link: {e:?}"));
            assert_eq!(link_wall.secret.reveal(), want_canonical);
            assert!(link_wall.from_link);
        } else {
            let want_link_only = v["link_only_error"]
                .as_str()
                .expect("raw valid vector must declare link_only_error");
            assert_eq!(want_link_only, "not_hermes", "{name}: raw link_only_error");
            let err = parse_p2p_pair_link_at(input.to_owned(), FIXED_NOW_SECS)
                .expect_err(&format!("raw vector {name} must be rejected by parse_p2p_pair_link_at"));
            assert_eq!(
                err.code(),
                want_link_only,
                "{name}: expected {want_link_only} from link-only parser"
            );

            let wall_err = parse_p2p_pair_link(input.to_owned())
                .expect_err(&format!("raw vector {name} must be rejected by parse_p2p_pair_link"));
            assert_eq!(wall_err.code(), want_link_only);
        }
    }

    // 2. Every invalid vector rejects with the exact expected error class and never echoes input.
    for inv in invalid {
        let name = inv["name"].as_str().unwrap();
        let input = inv["input"].as_str().unwrap();
        let want_err = inv["error"].as_str().unwrap();

        let err = parse_p2p_pairing_input_at(input.to_owned(), FIXED_NOW_SECS)
            .expect_err(&format!("invalid vector {name} unexpectedly succeeded"));
        assert_eq!(
            err.code(),
            want_err,
            "vector {name}: expected {want_err}, got {} ({})",
            err.code(),
            err.message()
        );

        let display = err.to_string();
        let debug = format!("{err:?}");
        assert!(!display.is_empty(), "{name}: error message must not be empty");
        assert!(
            !display.contains("hermes-p2p-v1:") && !debug.contains("hermes-p2p-v1:"),
            "{name}: error leaked invite prefix"
        );
        assert!(
            !display.contains("hermes-p2p://") && !debug.contains("hermes-p2p://"),
            "{name}: error leaked link prefix"
        );
        if input.len() >= 16 {
            let prefix: String = input.chars().take(16).collect();
            assert!(
                !display.contains(&prefix) && !debug.contains(&prefix),
                "{name}: error echoed untrusted input prefix"
            );
        }
        if want_err == "unsupported_link" {
            assert!(
                display.to_ascii_lowercase().contains("update angelos"),
                "{name}: unsupported_link must advise updating Angelos, got: {display}"
            );
        }

        // Link-only parser: verify explicit link_only_error field consistency and behavior.
        let trimmed = trim_outer_ascii_ws(input);
        let is_raw_inner_invite =
            trimmed.len() <= PAIRING_INPUT_MAX_BYTES && trimmed.starts_with("hermes-p2p-v1:");
        let link_only_override = inv.get("link_only_error").and_then(Value::as_str);
        if is_raw_inner_invite {
            assert_eq!(
                link_only_override,
                Some("not_hermes"),
                "vector {name}: invalid raw vector must declare link_only_error=not_hermes"
            );
        } else {
            assert_eq!(
                link_only_override, None,
                "vector {name}: non-raw invalid vector must not set link_only_error"
            );
        }
        let expected_link_err = link_only_override.unwrap_or(want_err);
        let link_err = parse_p2p_pair_link_at(input.to_owned(), FIXED_NOW_SECS)
            .expect_err(&format!("invalid vector {name} unexpectedly passed parse_p2p_pair_link_at"));
        assert_eq!(
            link_err.code(),
            expected_link_err,
            "vector {name}: parse_p2p_pair_link_at expected {expected_link_err}, got {}",
            link_err.code()
        );
    }
}

#[test]
fn pairing_link_vectors_file_matches_pinned_sha256_and_canonical_copy_when_set() {
    let local_bytes = std::fs::read(local_link_vectors_path())
        .expect("read local p2p-pairing-link-vectors.json");
    assert_eq!(
        local_bytes.as_slice(),
        include_bytes!("fixtures/p2p-pairing-link-vectors.json"),
        "embedded and on-disk p2p-pairing-link-vectors.json must match"
    );
    let local_sha = hex_encode(&sha256(&local_bytes));
    assert_eq!(
        local_sha, EXPECTED_LINK_VECTORS_SHA256,
        "core/tests/fixtures/p2p-pairing-link-vectors.json sha256 drifted"
    );

    let p2p_repo = read_env_present("HERMES_P2P_REPO").unwrap_or_else(|e| panic!("{e}"));
    let Some(canonical_path) =
        resolve_canonical_link_vectors_path(p2p_repo.as_deref()).unwrap_or_else(|e| panic!("{e}"))
    else {
        return;
    };

    let canonical_bytes = std::fs::read(&canonical_path)
        .unwrap_or_else(|e| panic!("read canonical link vectors {}: {e}", canonical_path.display()));
    assert_eq!(
        local_bytes,
        canonical_bytes,
        "core/tests/fixtures/p2p-pairing-link-vectors.json drifted from {}",
        canonical_path.display()
    );
    assert_eq!(
        hex_encode(&sha256(&canonical_bytes)),
        EXPECTED_LINK_VECTORS_SHA256,
        "canonical link vectors {} sha256 drifted",
        canonical_path.display()
    );
}

#[test]
fn protocol_doc_pins_current_link_vectors_sha256_and_error_precedence() {
    let doc_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("protocol")
        .join("p2p-invite-v1.md");
    let doc = std::fs::read_to_string(&doc_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", doc_path.display()));
    assert!(
        doc.contains(EXPECTED_LINK_VECTORS_SHA256),
        "protocol/p2p-invite-v1.md must pin EXPECTED_LINK_VECTORS_SHA256 ({EXPECTED_LINK_VECTORS_SHA256})"
    );

    // Every malformed syntax check runs BEFORE host dispatch (malformed_link > unsupported_link).
    let malformed_cases = [
        "hermes-p2p://future?code=%GG",
        "hermes-p2p://future?x=%ZZ",
        "hermes-p2p://future?code=a+b",
        "hermes-p2p://future?code=a&code=b",
        "hermes-p2p://future?%63ode=a",
        "hermes-p2p://future",
        "hermes-p2p://future?",
        "hermes-p2p://future?x=1",
        "hermes-p2p://future?code=a#frag",
        "hermes-p2p://pair?code=bad&foo=%GG",
    ];
    for input in malformed_cases {
        let err = parse_p2p_pair_link_at(input.to_owned(), FIXED_NOW_SECS).unwrap_err();
        assert_eq!(err.code(), "malformed_link", "expected malformed_link for {input}");
    }

    // Well-formed unknown-host link with a non-v1 code yields unsupported_link (not invite:bad_prefix).
    let err = parse_p2p_pair_link_at(
        "hermes-p2p://future?code=v2-envelope-payload".to_owned(),
        FIXED_NOW_SECS,
    )
    .unwrap_err();
    assert_eq!(err.code(), "unsupported_link");
}

#[test]
fn resolve_canonical_link_vectors_path_enforces_strict_env_rules() {
    let scratch = temp_dir();

    // Absent -> Ok(None).
    assert_eq!(resolve_canonical_link_vectors_path(None).unwrap(), None);

    // Present empty or whitespace-only -> Err (never skip).
    assert!(resolve_canonical_link_vectors_path(Some("")).is_err());
    assert!(resolve_canonical_link_vectors_path(Some("   \t ")).is_err());

    // Missing path or directory lacking test/p2p-pairing-link-vectors.json -> Err.
    let missing = scratch.join("does-not-exist");
    assert!(resolve_canonical_link_vectors_path(Some(missing.to_str().unwrap())).is_err());

    let incomplete = scratch.join("incomplete-repo");
    std::fs::create_dir_all(incomplete.join("test")).unwrap();
    assert!(resolve_canonical_link_vectors_path(Some(incomplete.to_str().unwrap())).is_err());

    // Valid checkout -> Ok(Some(path)).
    let valid_repo = scratch.join("hermes-p2p");
    std::fs::create_dir_all(valid_repo.join("test")).unwrap();
    let vec_path = valid_repo.join("test").join("p2p-pairing-link-vectors.json");
    std::fs::write(&vec_path, "{}\n").unwrap();
    assert_eq!(
        resolve_canonical_link_vectors_path(Some(valid_repo.to_str().unwrap())).unwrap(),
        Some(vec_path)
    );

    // Same strict rules for QR fixtures dir resolution.
    assert_eq!(resolve_canonical_qr_fixtures_dir(None).unwrap(), None);
    assert!(resolve_canonical_qr_fixtures_dir(Some("")).is_err());
    assert!(resolve_canonical_qr_fixtures_dir(Some("  \n\t ")).is_err());
    assert!(resolve_canonical_qr_fixtures_dir(Some(missing.to_str().unwrap())).is_err());
    assert!(resolve_canonical_qr_fixtures_dir(Some(incomplete.to_str().unwrap())).is_err());
    let qr_dir = valid_repo.join("test").join("qr-fixtures");
    std::fs::create_dir_all(&qr_dir).unwrap();
    assert_eq!(
        resolve_canonical_qr_fixtures_dir(Some(valid_repo.to_str().unwrap())).unwrap(),
        Some(qr_dir)
    );
}

#[test]
fn pairing_input_error_display_and_debug_never_echo_payload_fragments() {
    // Adversarial inner invite payloads whose raw P2pInviteError messages contain payload text
    // (duplicate key name, unsupported version literal, bad bootstrap entry).
    let dup_sentinel = "SECRET_DUP_KEY_SENTINEL_9481";
    let dup_code = wrap_invite_payload_json(&format!(
        "{{\"v\":1,\"{dup_sentinel}\":1,\"{dup_sentinel}\":2}}"
    ));
    let ver_sentinel = "999888777666555";
    let ver_code = wrap_invite_payload_json(&format!("{{\"v\":{ver_sentinel}}}"));
    let boot_sentinel = "secret-bootstrap-host-7319.invalid:99999";
    let server_key = "11".repeat(32);
    let t_b64u = base64url_encode_nopad(&[0x42u8; 32]);
    let boot_code = wrap_invite_payload_json(&format!(
        "{{\"v\":1,\"s\":\"{server_key}\",\"t\":\"{t_b64u}\",\"e\":1893456000,\"b\":[\"{boot_sentinel}\"]}}"
    ));

    let cases = [
        (
            format!("hermes-p2p://pair?code={dup_code}"),
            P2pInviteErrorKind::DuplicateKey,
            dup_sentinel,
        ),
        (dup_code, P2pInviteErrorKind::DuplicateKey, dup_sentinel),
        (
            format!("hermes-p2p://pair?code={ver_code}"),
            P2pInviteErrorKind::UnsupportedVersion,
            ver_sentinel,
        ),
        (
            format!("hermes-p2p://pair?code={boot_code}"),
            P2pInviteErrorKind::BadField,
            boot_sentinel,
        ),
    ];

    for (input, expected_kind, sentinel) in cases {
        let err = parse_p2p_pairing_input_at(input, FIXED_NOW_SECS).unwrap_err();
        assert!(
            matches!(err, P2pPairingInputError::Invite { kind, .. } if kind == expected_kind),
            "expected Invite({expected_kind:?}), got {err:?}"
        );
        let display = err.to_string();
        let debug = format!("{err:?}");
        assert!(
            !display.contains(sentinel) && !debug.contains(sentinel),
            "error leaked sentinel {sentinel:?}: display={display:?} debug={debug:?}"
        );
        assert!(
            !display.contains(&t_b64u) && !debug.contains(&t_b64u),
            "error leaked secret t"
        );
    }
}

#[test]
fn pairing_input_expiry_matches_invite_clock_skew_boundary() {
    let server_key = "aa".repeat(32);
    let secret_t = [0x5au8; 32];
    let expires_at = 1_800_000_000u64;
    let (_, code) = encode_invite_code(&server_key, &secret_t, expires_at, Some("Lab"), None).unwrap();
    let link = format!("hermes-p2p://pair?code={code}");

    for (now, expect_expired) in [
        (expires_at, false),
        (expires_at + 60, false),
        (expires_at + 61, true),
    ] {
        let from_raw = parse_p2p_pairing_input_at(code.clone(), now).unwrap();
        let from_link = parse_p2p_pairing_input_at(link.clone(), now).unwrap();
        let link_only = parse_p2p_pair_link_at(link.clone(), now).unwrap();
        let invite = parse_p2p_invite_at(code.clone(), now).unwrap();

        assert_eq!(from_raw.preview, invite);
        assert_eq!(from_link.preview, invite);
        assert_eq!(link_only.preview, invite);
        assert_eq!(from_link.preview.likely_expired, expect_expired);
        assert_eq!(from_raw.secret.reveal(), code);
        assert_eq!(from_link.secret.reveal(), code);
        assert!(!from_raw.from_link);
        assert!(from_link.from_link);
        assert!(link_only.from_link);
    }
}

fn collect_qr_fixture_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            if !path.is_file() {
                return None;
            }
            let name = path.file_name()?.to_str()?.to_owned();
            if name.ends_with(".png") || name.ends_with(".link.txt") {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    names.sort();
    names
}

#[test]
fn qr_fixture_links_parse_cleanly_and_match_pinned_sha256_and_upstream_copy() {
    let qr_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("qr");
    let expected_names: Vec<String> = EXPECTED_QR_FIXTURES
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    assert_eq!(
        collect_qr_fixture_names(&qr_dir),
        expected_names,
        "core/tests/fixtures/qr file set drifted from EXPECTED_QR_FIXTURES"
    );

    let readme = std::fs::read_to_string(qr_dir.join("README.md"))
        .expect("read core/tests/fixtures/qr/README.md");

    // Verify pinned SHA-256 of all 8 files, PNG headers, README parity, and link parsing.
    for &(file_name, expected_sha) in EXPECTED_QR_FIXTURES {
        let local_path = qr_dir.join(file_name);
        let bytes = std::fs::read(&local_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", local_path.display()));
        let actual_sha = hex_encode(&sha256(&bytes));
        assert_eq!(
            actual_sha, expected_sha,
            "{} sha256 drifted",
            local_path.display()
        );
        assert!(
            readme.contains(expected_sha),
            "core/tests/fixtures/qr/README.md missing pinned sha256 for {file_name} ({expected_sha})"
        );

        if file_name.ends_with(".png") {
            assert!(
                bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "{} is not a valid PNG",
                local_path.display()
            );
        } else if file_name.ends_with(".link.txt") {
            let link = String::from_utf8(bytes)
                .unwrap_or_else(|e| panic!("{} is not UTF-8: {e}", local_path.display()));
            let parsed = parse_p2p_pair_link_at(link.clone(), FIXED_NOW_SECS)
                .unwrap_or_else(|e| panic!("QR fixture {} failed parse_p2p_pair_link_at: {e:?}", local_path.display()));
            assert!(parsed.from_link);
            let general = parse_p2p_pairing_input_at(link, FIXED_NOW_SECS).unwrap();
            assert_eq!(general.secret.reveal(), parsed.secret.reveal());
            assert_eq!(general.preview, parsed.preview);
            assert_eq!(general.from_link, parsed.from_link);
            let raw_preview = parse_p2p_invite_at(parsed.secret.reveal(), FIXED_NOW_SECS).unwrap();
            assert_eq!(parsed.preview, raw_preview);
        }
    }

    // Strict explicit-env check: when HERMES_P2P_REPO is set, every fixture must match byte-for-byte.
    let p2p_repo = read_env_present("HERMES_P2P_REPO").unwrap_or_else(|e| panic!("{e}"));
    let Some(canonical_qr_dir) =
        resolve_canonical_qr_fixtures_dir(p2p_repo.as_deref()).unwrap_or_else(|e| panic!("{e}"))
    else {
        return;
    };

    assert_eq!(
        collect_qr_fixture_names(&canonical_qr_dir),
        expected_names,
        "{} file set drifted from EXPECTED_QR_FIXTURES",
        canonical_qr_dir.display()
    );
    for &(file_name, expected_sha) in EXPECTED_QR_FIXTURES {
        let local_bytes = std::fs::read(qr_dir.join(file_name)).unwrap();
        let canonical_path = canonical_qr_dir.join(file_name);
        let canonical_bytes = std::fs::read(&canonical_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", canonical_path.display()));
        assert_eq!(
            local_bytes,
            canonical_bytes,
            "core/tests/fixtures/qr/{file_name} drifted from {}",
            canonical_path.display()
        );
        assert_eq!(
            hex_encode(&sha256(&canonical_bytes)),
            expected_sha,
            "{} sha256 drifted",
            canonical_path.display()
        );
    }
}

// MARK: - Redemption parity (link + canonical code) and D3 "already used" text

#[derive(Default)]
struct MemorySecretStore {
    slots: Mutex<HashMap<String, Vec<u8>>>,
}

impl SecretStore for MemorySecretStore {
    fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        Ok(self.slots.lock().unwrap().get(&name).cloned())
    }
    fn write(&self, name: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
        self.slots.lock().unwrap().insert(name, value);
        Ok(())
    }
    fn delete(&self, name: String) -> Result<(), SecretStoreError> {
        self.slots.lock().unwrap().remove(&name);
        Ok(())
    }
}

struct NoopRedeemListener;
impl P2pRedeemListener for NoopRedeemListener {
    fn on_stage(&self, _stage: P2pRedeemStage) {}
}

enum InviteReply {
    Accept {
        expected_auth_b64u: String,
        expected_server: String,
        label: String,
    },
    Reject(&'static str),
}

struct RedeemMockTransport {
    sink: Mutex<Option<Arc<P2pInboundSink>>>,
    decoder: Mutex<FrameDecoder>,
    gen: AtomicU64,
    reply: Mutex<InviteReply>,
    stream_buffers: Mutex<HashMap<u32, Vec<u8>>>,
}

impl RedeemMockTransport {
    fn new(reply: InviteReply) -> Self {
        Self {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            reply: Mutex::new(reply),
            stream_buffers: Mutex::new(HashMap::new()),
        }
    }

    fn set_reply(&self, reply: InviteReply) {
        *self.reply.lock().unwrap() = reply;
    }
}

impl P2pTransport for RedeemMockTransport {
    fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
        *self.sink.lock().unwrap() = Some(sink);
    }

    fn ensure_started(&self) -> Result<u64, P2pTransportError> {
        let cur = self.gen.load(Ordering::SeqCst);
        if cur > 0 {
            return Ok(cur);
        }
        let next = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(sink) = self.sink.lock().unwrap().clone() {
            sink.on_ipc_bytes(
                next,
                encode_control(&json!({ "op": "ready", "proto": 1, "version": 1 })).unwrap(),
            );
        }
        Ok(next)
    }

    fn send_ipc(&self, generation: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
        if generation != self.gen.load(Ordering::SeqCst) {
            return Err(P2pTransportError::StaleGeneration);
        }
        let frames = self
            .decoder
            .lock()
            .unwrap()
            .push(&data)
            .map_err(|e| P2pTransportError::Failed {
                message: e.to_string(),
            })?;
        let sink = self.sink.lock().unwrap().clone().unwrap();
        for frame in frames {
            match frame.kind {
                FrameType::Control => {
                    let msg: Value = serde_json::from_slice(&frame.payload).unwrap();
                    if msg["op"].as_str() == Some("open") {
                        let req_id = msg["req_id"].as_u64().unwrap();
                        let stream_id = msg["stream_id"].as_u64().unwrap() as u32;
                        let target_key = msg["target_key"].as_str().unwrap().to_owned();
                        sink.on_ipc_bytes(
                            generation,
                            encode_control(&json!({
                                "op": "opened",
                                "proto": 1,
                                "req_id": req_id,
                                "stream_id": stream_id,
                                "remote_key": target_key,
                            }))
                            .unwrap(),
                        );
                    }
                }
                FrameType::Data => {
                    self.stream_buffers
                        .lock()
                        .unwrap()
                        .entry(frame.stream_id)
                        .or_default()
                        .extend_from_slice(&frame.payload);
                }
                FrameType::Eof => {
                    let buf = self
                        .stream_buffers
                        .lock()
                        .unwrap()
                        .remove(&frame.stream_id)
                        .unwrap_or_default();
                    let line = String::from_utf8(buf).unwrap();
                    let req: Value = serde_json::from_str(line.trim()).unwrap();
                    let reply_line = match &*self.reply.lock().unwrap() {
                        InviteReply::Accept {
                            expected_auth_b64u,
                            expected_server,
                            label,
                        } => {
                            if req["v"].as_u64() == Some(1)
                                && req["s"].as_str() == Some(expected_server.as_str())
                                && req["auth"].as_str() == Some(expected_auth_b64u.as_str())
                            {
                                format!("{{\"ok\":true,\"label\":\"{label}\"}}\n")
                            } else {
                                "{\"ok\":false,\"error\":\"invalid\"}\n".to_owned()
                            }
                        }
                        InviteReply::Reject(err_code) => {
                            format!("{{\"ok\":false,\"error\":\"{err_code}\"}}\n")
                        }
                    };
                    sink.on_ipc_bytes(
                        generation,
                        encode_frame(FrameType::Data, frame.stream_id, reply_line.as_bytes())
                            .unwrap(),
                    );
                    sink.on_ipc_bytes(generation, encode_eof(frame.stream_id).unwrap());
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn terminate(&self, generation: u64) {
        let _ = self.gen.compare_exchange(generation, 0, Ordering::SeqCst, Ordering::SeqCst);
    }
    fn suspend(&self) {}
    fn resume(&self) {}
    fn shutdown(&self) {
        self.gen.store(0, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn redeem_accepts_previewed_link_and_canonical_code_and_used_error_includes_d3_guidance() {
    let server_key = "33".repeat(32);
    let secret_t = [0x7bu8; 32];
    let (_, raw_code) = encode_invite_code(
        &server_key,
        &secret_t,
        1_893_456_000,
        Some("Studio"),
        Some(&["127.0.0.1:49737".to_owned()]),
    )
    .unwrap();
    let encoded_colon_code = raw_code.replacen(':', "%3A", 1);
    let link = format!("  HERMES-P2P://PAIR/?utm=qr&code={encoded_colon_code}&ref=cam \n");

    let parsed = parse_p2p_pair_link_at(link.clone(), FIXED_NOW_SECS).unwrap();
    assert_eq!(parsed.secret.reveal(), raw_code);
    assert!(parsed.from_link);

    let inner = parse_invite_internal(&raw_code).unwrap();
    let expected_auth = inner.auth_b64u().to_string();

    // 1. Redeeming the raw pairing link directly succeeds.
    {
        let dir = temp_dir();
        let store = Arc::new(MemorySecretStore::default());
        let manager = MultiGatewayManager::with_secret_store(
            dir.to_string_lossy().into_owned(),
            store,
        )
        .unwrap();
        let client = HermesClient::new(manager);
        let mock = Arc::new(RedeemMockTransport::new(InviteReply::Accept {
            expected_auth_b64u: expected_auth.clone(),
            expected_server: server_key.clone(),
            label: "LinkDevice".into(),
        }));
        client.set_p2p_transport(mock);

        let outcome = client
            .redeem_p2p_invite(
                link.clone(),
                None,
                "Victor".into(),
                true,
                5_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap();
        match outcome {
            P2pRedeemOutcome::Paired { gateway } => {
                assert_eq!(gateway.p2p_server_key.as_deref(), Some(server_key.as_str()));
                assert_eq!(gateway.p2p_label.as_deref(), Some("LinkDevice"));
                assert!(!gateway.p2p_pending);
            }
            other => panic!("expected Paired, got {other:?}"),
        }
    }

    // 2. Redeeming `parsed.secret` directly via `redeem_p2p_invite_secret` succeeds without
    //    revealing the code into app strings, and `used` error includes backtick-free D3 text.
    {
        let dir = temp_dir();
        let store = Arc::new(MemorySecretStore::default());
        let manager = MultiGatewayManager::with_secret_store(
            dir.to_string_lossy().into_owned(),
            store,
        )
        .unwrap();
        let client = HermesClient::new(manager);
        let mock = Arc::new(RedeemMockTransport::new(InviteReply::Reject("used")));
        client.set_p2p_transport(mock.clone());

        let used_err = client
            .redeem_p2p_invite_secret(
                parsed.secret.clone(),
                None,
                "Victor".into(),
                true,
                5_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap_err();
        match used_err {
            HermesError::Refused { reason, message } => {
                assert_eq!(reason, "invite_used");
                assert!(
                    !message.contains('`'),
                    "invite_used user-facing text must not contain literal backticks: {message}"
                );
                assert!(
                    message.contains(
                        "If you didn't use it, run hermes-p2p list on the server and unpair devices you don't recognise."
                    ),
                    "invite_used error missing D3 guidance: {message}"
                );
            }
            other => panic!("expected Refused(invite_used), got {other:?}"),
        }

        // Now accept `parsed.secret` on a fresh attempt without revealing it.
        mock.set_reply(InviteReply::Accept {
            expected_auth_b64u: expected_auth.clone(),
            expected_server: server_key.clone(),
            label: "SecretObjectDevice".into(),
        });
        let outcome = client
            .redeem_p2p_invite_secret(
                parsed.secret,
                None,
                "Victor".into(),
                true,
                5_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap();
        match outcome {
            P2pRedeemOutcome::Paired { gateway } => {
                assert_eq!(gateway.p2p_server_key.as_deref(), Some(server_key.as_str()));
                assert_eq!(gateway.p2p_label.as_deref(), Some("SecretObjectDevice"));
                assert!(!gateway.p2p_pending);
            }
            other => panic!("expected Paired, got {other:?}"),
        }

        // Invalid link to redeem_p2p_invite returns InvalidConfig without echoing untrusted input.
        let secret_marker = "NEVER_ECHO_THIS_SENTINEL_9981";
        let bad_err = client
            .redeem_p2p_invite(
                format!("hermes-p2p://pair?code={secret_marker}#frag"),
                None,
                "Victor".into(),
                true,
                5_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap_err();
        match bad_err {
            HermesError::InvalidConfig { message } => {
                assert!(
                    !message.contains(secret_marker),
                    "redeem_p2p_invite echoed invalid link input: {message}"
                );
            }
            other => panic!("expected InvalidConfig, got {other:?}"),
        }
    }

    // 3. Transition compatibility: any code accepted by legacy `parse_p2p_invite` (including one
    //    with ASCII whitespace inside the `hermes-p2p-v1:` prefix) previews AND redeems identically.
    {
        let split_prefix_code = raw_code.replacen("hermes-", "hermes-\n  ", 1);
        let preview_split = parse_p2p_invite_at(split_prefix_code.clone(), FIXED_NOW_SECS).unwrap();
        let preview_raw = parse_p2p_invite_at(raw_code.clone(), FIXED_NOW_SECS).unwrap();
        assert_eq!(preview_split, preview_raw);

        // Confirm the strict pairing-input parser itself still classifies whitespace-in-prefix as
        // NotHermes (matching pairing-link.mjs), while redeem falls back to parse_invite_internal.
        let strict_err = parse_p2p_pairing_input_at(split_prefix_code.clone(), FIXED_NOW_SECS)
            .unwrap_err();
        assert_eq!(strict_err.code(), "not_hermes");

        let dir = temp_dir();
        let store = Arc::new(MemorySecretStore::default());
        let manager = MultiGatewayManager::with_secret_store(
            dir.to_string_lossy().into_owned(),
            store,
        )
        .unwrap();
        let client = HermesClient::new(manager);
        let mock = Arc::new(RedeemMockTransport::new(InviteReply::Accept {
            expected_auth_b64u: expected_auth,
            expected_server: server_key.clone(),
            label: "SplitPrefixDevice".into(),
        }));
        client.set_p2p_transport(mock);

        let outcome = client
            .redeem_p2p_invite(
                split_prefix_code,
                None,
                "Victor".into(),
                true,
                5_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap();
        match outcome {
            P2pRedeemOutcome::Paired { gateway } => {
                assert_eq!(gateway.p2p_server_key.as_deref(), Some(server_key.as_str()));
                assert_eq!(gateway.p2p_label.as_deref(), Some("SplitPrefixDevice"));
                assert!(!gateway.p2p_pending);
            }
            other => panic!("expected Paired for split-prefix legacy invite, got {other:?}"),
        }

        // Fallback rejection must never echo untrusted payload text (e.g. duplicate key sentinel).
        let dup_sentinel = "SPLIT_PREFIX_SENTINEL_7741";
        let dup_raw = wrap_invite_payload_json(&format!(
            "{{\"v\":1,\"{dup_sentinel}\":1,\"{dup_sentinel}\":2}}"
        ));
        let split_dup = dup_raw.replacen("hermes-", "hermes-\n", 1);
        let fallback_err = client
            .redeem_p2p_invite(
                split_dup,
                None,
                "Victor".into(),
                true,
                5_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap_err();
        match fallback_err {
            HermesError::InvalidConfig { message } => {
                assert!(
                    !message.contains(dup_sentinel),
                    "redeem fallback leaked sentinel: {message}"
                );
            }
            other => panic!("expected InvalidConfig, got {other:?}"),
        }
    }
}
