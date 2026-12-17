//! Normative Hermes P2P pairing link & raw invite input parser (D1 / D2).
//!
//! Accepts either:
//! - a `hermes-p2p://pair?code=<invite>` pairing link (`from_link = true`), or
//! - a raw `hermes-p2p-v1:...` invite code (`from_link = false`, in the general parser only).
//!
//! Security properties:
//! - Outer ASCII whitespace is trimmed first, followed by a strict 16 KiB UTF-8 byte cap.
//! - Rejects non-ASCII, control chars, embedded whitespace, fragments, opaque URIs, userinfo,
//!   ports, extra paths, duplicate/missing/empty `code`, percent-encoded `code` keys (`%63ode`),
//!   literal `+`, and malformed `%` escapes.
//! - Unknown query parameters are syntactically validated (no `+`, valid `%XX`) and ignored.
//! - `P2pPairingInput` carries the normalized invite code inside an opaque `P2pInviteSecret`
//!   object whose `Display` and `Debug` implementations always redact the secret across Rust,
//!   Swift, and Kotlin bindings.
//! - Every `P2pPairingInputError` message is a fixed static string that never echoes untrusted
//!   input or invite secrets.

use std::fmt;
use std::sync::Arc;

use zeroize::Zeroizing;

use super::invite::{
    parse_invite_internal, P2pInviteErrorKind, P2pInvitePreview, ParsedInvite, INVITE_PREFIX,
};

pub const PAIRING_LINK_SCHEME: &str = "hermes-p2p";
pub const PAIRING_LINK_HOST: &str = "pair";
pub const PAIRING_LINK_PREFIX: &str = "hermes-p2p://pair?code=";
pub const PAIRING_INPUT_MAX_BYTES: usize = 16_384;

const SCHEME_COLON_LEN: usize = 11; // "hermes-p2p:".len()

/// Opaque handle holding a normalized `hermes-p2p-v1:...` bearer invite secret.
///
/// String and debug representations are always redacted across Rust, Swift, and Kotlin so the
/// bearer code cannot leak through `toString()`, `description`, `debugDescription`, or string
/// interpolation. Prefer passing this object directly to `redeem_p2p_invite_secret` rather than
/// calling `reveal()`.
#[derive(uniffi::Object)]
#[uniffi::export(Display, Debug)]
pub struct P2pInviteSecret {
    canonical_code: Zeroizing<String>,
}

impl P2pInviteSecret {
    pub(crate) fn new(canonical_code: String) -> Self {
        Self {
            canonical_code: Zeroizing::new(canonical_code),
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        self.canonical_code.as_str()
    }
}

impl fmt::Display for P2pInviteSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("P2pInviteSecret(<redacted>)")
    }
}

impl fmt::Debug for P2pInviteSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("P2pInviteSecret(<redacted>)")
    }
}

#[uniffi::export]
impl P2pInviteSecret {
    /// Return the canonical ASCII-whitespace-free `hermes-p2p-v1:...` invite string.
    ///
    /// Prefer passing this handle directly to `redeem_p2p_invite_secret` so the bearer secret
    /// never needs to enter managed strings, logs, or UI state.
    pub fn reveal(&self) -> String {
        self.canonical_code.as_str().to_owned()
    }
}

/// Normalized result of parsing a Hermes P2P pairing link or raw invite code.
///
/// Carries the bearer invite inside an opaque `P2pInviteSecret` so string and debug
/// representations never expose the invite code.
#[derive(Clone, uniffi::Record)]
pub struct P2pPairingInput {
    /// Opaque bearer invite secret ready for `redeem_p2p_invite_secret` (always redacted in
    /// string and debug output).
    pub secret: Arc<P2pInviteSecret>,
    /// Offline preview metadata derived from the invite (contains no bearer secret).
    pub preview: P2pInvitePreview,
    /// `true` when the input was a `hermes-p2p://pair` link; `false` for a raw invite code.
    pub from_link: bool,
}

impl fmt::Debug for P2pPairingInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("P2pPairingInput")
            .field("secret", &self.secret)
            .field("preview", &self.preview)
            .field("from_link", &self.from_link)
            .finish()
    }
}

/// Typed error classes for pairing link and raw invite input parsing (D1 / D2).
///
/// Every message is a fixed string and never echoes untrusted input or invite secrets.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum P2pPairingInputError {
    #[error("{message}")]
    NotHermes { message: String },
    #[error("{message}")]
    MalformedLink { message: String },
    #[error("{message}")]
    UnsupportedLink { message: String },
    #[error("{message}")]
    TooLong { message: String },
    #[error("{message}")]
    Invite {
        kind: P2pInviteErrorKind,
        message: String,
    },
}

impl P2pPairingInputError {
    fn not_hermes(message: &'static str) -> Self {
        Self::NotHermes {
            message: message.to_owned(),
        }
    }

    fn malformed_link(message: &'static str) -> Self {
        Self::MalformedLink {
            message: message.to_owned(),
        }
    }

    fn unsupported_link() -> Self {
        Self::UnsupportedLink {
            message: "This Hermes pairing link is not supported by this version of Angelos. Update Angelos to use it.".to_owned(),
        }
    }

    fn too_long() -> Self {
        Self::TooLong {
            message: "Pairing input exceeds the maximum length (16 KiB).".to_owned(),
        }
    }

    fn from_invite_kind(kind: P2pInviteErrorKind) -> Self {
        // Always use fixed static strings — never forward raw P2pInviteError messages that may
        // contain payload fragments (e.g. duplicate key names, version literals, or bootstrap text).
        let message = match kind {
            P2pInviteErrorKind::TooLong => "Invite code is too long (maximum 4096 characters).",
            P2pInviteErrorKind::BadPrefix => "Invite code has an unrecognized prefix.",
            P2pInviteErrorKind::BadFormat => "Invite code is incomplete or malformed.",
            P2pInviteErrorKind::BadChecksum => {
                "Invite code checksum does not match — check for a copy or paste error."
            }
            P2pInviteErrorKind::BadEncoding => "Invite code contains invalid encoding.",
            P2pInviteErrorKind::BadJson => "Invite code payload is not valid JSON.",
            P2pInviteErrorKind::DuplicateKey => "Invite code payload contains a duplicate field.",
            P2pInviteErrorKind::UnsupportedVersion => {
                "Unsupported invite code version; update Angelos to use it."
            }
            P2pInviteErrorKind::BadField => "Invite code payload contains an invalid field.",
        };
        Self::Invite {
            kind,
            message: message.to_owned(),
        }
    }

    /// Canonical machine-readable error class matching `p2p-pairing-link-vectors.json`.
    pub fn code(&self) -> String {
        match self {
            Self::NotHermes { .. } => "not_hermes".to_owned(),
            Self::MalformedLink { .. } => "malformed_link".to_owned(),
            Self::UnsupportedLink { .. } => "unsupported_link".to_owned(),
            Self::TooLong { .. } => "too_long".to_owned(),
            Self::Invite { kind, .. } => format!("invite:{}", kind.as_str()),
        }
    }

    /// Fixed human-readable error message (never echoes untrusted input).
    pub fn message(&self) -> &str {
        match self {
            Self::NotHermes { message }
            | Self::MalformedLink { message }
            | Self::UnsupportedLink { message }
            | Self::TooLong { message }
            | Self::Invite { message, .. } => message,
        }
    }
}

/// ASCII whitespace matching Invite Protocol v1 & Pairing Link v1 (`[ \t\r\n\v\f]`).
/// Note: Rust's `u8::is_ascii_whitespace` omits `\x0b` (vertical tab), so we match explicitly.
fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

fn trim_outer_ascii_ws(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut end = bytes.len();
    while start < end && is_ascii_ws(bytes[start]) {
        start += 1;
    }
    while end > start && is_ascii_ws(bytes[end - 1]) {
        end -= 1;
    }
    &s[start..end]
}

fn is_printable_non_space_ascii(b: u8) -> bool {
    (0x21..=0x7e).contains(&b)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// Bare hostname validation matching `^[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?$` per label
/// (1..=63 bytes per label, RFC 1035), 1..=253 bytes total, with no userinfo (`@`) or port (`:`).
fn is_valid_host(authority: &str) -> bool {
    if authority.is_empty() || authority.len() > 253 {
        return false;
    }
    if authority.contains('@') || authority.contains(':') {
        return false;
    }
    for label in authority.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 {
            return false;
        }
        if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
            return false;
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            return false;
        }
    }
    true
}

/// Percent-decode a query component once. Rejects literal `+` and malformed `%` escapes.
/// When `require_printable_ascii` is true, also rejects any resulting byte outside `0x21..=0x7E`.
fn percent_decode_query_part(
    raw: &str,
    require_printable_ascii: bool,
) -> std::result::Result<Vec<u8>, P2pPairingInputError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'+' {
            return Err(P2pPairingInputError::malformed_link(
                "Pairing link contains a disallowed plus sign.",
            ));
        }
        if b == b'%' {
            if i + 2 >= bytes.len() {
                return Err(P2pPairingInputError::malformed_link(
                    "Pairing link contains a truncated percent-escape.",
                ));
            }
            let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) else {
                return Err(P2pPairingInputError::malformed_link(
                    "Pairing link contains an invalid percent-escape.",
                ));
            };
            let decoded = (hi << 4) | lo;
            if require_printable_ascii && !is_printable_non_space_ascii(decoded) {
                return Err(P2pPairingInputError::malformed_link(
                    "Pairing link code contains a disallowed character.",
                ));
            }
            out.push(decoded);
            i += 3;
        } else {
            if require_printable_ascii && !is_printable_non_space_ascii(b) {
                return Err(P2pPairingInputError::malformed_link(
                    "Pairing link code contains a disallowed character.",
                ));
            }
            out.push(b);
            i += 1;
        }
    }
    Ok(out)
}

fn validate_inner_invite(
    code_str: &str,
    from_link: bool,
) -> std::result::Result<(ParsedInvite, String, bool), P2pPairingInputError> {
    let parsed = parse_invite_internal(code_str)
        .map_err(|e| P2pPairingInputError::from_invite_kind(e.kind()))?;
    let canonical_code = if from_link {
        code_str.to_owned()
    } else {
        code_str
            .bytes()
            .filter(|&b| !is_ascii_ws(b))
            .map(|b| b as char)
            .collect()
    };
    Ok((parsed, canonical_code, from_link))
}

fn parse_link_trimmed(
    trimmed: &str,
) -> std::result::Result<(ParsedInvite, String, bool), P2pPairingInputError> {
    // Step 4: every byte in a link must be printable non-space ASCII (0x21..=0x7E) and no '#'.
    if !trimmed.bytes().all(is_printable_non_space_ascii) {
        return Err(P2pPairingInputError::malformed_link(
            "Pairing link contains a disallowed character.",
        ));
    }
    if trimmed.as_bytes().contains(&b'#') {
        return Err(P2pPairingInputError::malformed_link(
            "Pairing link must not contain a fragment.",
        ));
    }

    // Step 5: mandatory "//" authority syntax after the 11-byte "hermes-p2p:" scheme.
    let after_scheme = &trimmed[SCHEME_COLON_LEN..];
    let Some(after_slashes) = after_scheme.strip_prefix("//") else {
        return Err(P2pPairingInputError::malformed_link(
            "Pairing link must use // authority syntax.",
        ));
    };

    let (authority_and_path, query) = match after_slashes.split_once('?') {
        Some((ap, q)) => (ap, Some(q)),
        None => (after_slashes, None),
    };
    let (authority, path_part) = match authority_and_path.find('/') {
        Some(idx) => (&authority_and_path[..idx], &authority_and_path[idx..]),
        None => (authority_and_path, ""),
    };

    if !is_valid_host(authority) {
        return Err(P2pPairingInputError::malformed_link(
            "Pairing link has an invalid authority.",
        ));
    }
    if !path_part.is_empty() && path_part != "/" {
        return Err(P2pPairingInputError::malformed_link(
            "Pairing link has an unsupported path.",
        ));
    }

    // Step 6: query syntax & code parameter checks run BEFORE host dispatch so that
    // malformed_link always takes precedence over unsupported_link (D1/D2).
    let Some(query) = query.filter(|q| !q.is_empty()) else {
        return Err(P2pPairingInputError::malformed_link(
            "Pairing link is missing the code parameter.",
        ));
    };

    let mut found_code: Option<String> = None;

    for seg in query.split('&') {
        if seg.is_empty() {
            return Err(P2pPairingInputError::malformed_link(
                "Pairing link contains an empty query parameter.",
            ));
        }
        let (raw_key, raw_val) = match seg.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (seg, None),
        };
        if raw_key.is_empty() {
            return Err(P2pPairingInputError::malformed_link(
                "Pairing link contains an empty parameter key.",
            ));
        }

        // Validate percent-escapes and disallow '+' in every parameter key.
        let key_bytes = percent_decode_query_part(raw_key, false)?;

        if raw_key == "code" {
            let Some(val) = raw_val.filter(|v| !v.is_empty()) else {
                return Err(P2pPairingInputError::malformed_link(
                    "Pairing link has an empty code parameter.",
                ));
            };
            if found_code.is_some() {
                return Err(P2pPairingInputError::malformed_link(
                    "Pairing link has a duplicate code parameter.",
                ));
            }
            let val_bytes = percent_decode_query_part(val, true)?;
            // Every byte is guaranteed printable ASCII (0x21..=0x7E).
            let code_str = String::from_utf8(val_bytes).map_err(|_| {
                P2pPairingInputError::malformed_link(
                    "Pairing link code contains a disallowed character.",
                )
            })?;
            found_code = Some(code_str);
        } else {
            // Reject percent-encoded 'code' key smuggling (e.g. %63ode) whether sole or alongside 'code'.
            if key_bytes.as_slice() == b"code" {
                return Err(P2pPairingInputError::malformed_link(
                    "Pairing link code key must not be percent-encoded.",
                ));
            }
            // Unknown parameters are syntactically validated (no '+', valid %XX) and otherwise ignored.
            if let Some(val) = raw_val {
                let _ = percent_decode_query_part(val, false)?;
            }
        }
    }

    let Some(code_str) = found_code else {
        return Err(P2pPairingInputError::malformed_link(
            "Pairing link is missing the code parameter.",
        ));
    };

    // Step 7: ASCII case-insensitive host dispatch; only an otherwise well-formed link with an
    // unknown host yields unsupported_link (runs before inner Invite Protocol v1 validation).
    if !authority.eq_ignore_ascii_case(PAIRING_LINK_HOST) {
        return Err(P2pPairingInputError::unsupported_link());
    }

    // Step 8: inner Invite Protocol v1 validation.
    validate_inner_invite(&code_str, true)
}

fn parse_internal(
    text: &str,
    allow_raw: bool,
) -> std::result::Result<(ParsedInvite, String, bool), P2pPairingInputError> {
    // Step 1: outer ASCII whitespace trim.
    let trimmed = trim_outer_ascii_ws(text);
    if trimmed.is_empty() {
        return Err(P2pPairingInputError::not_hermes(if allow_raw {
            "Not a Hermes pairing link or invite code."
        } else {
            "Not a Hermes pairing link."
        }));
    }

    // Step 2: pre-parse UTF-8 byte cap (16 KiB).
    if trimmed.len() > PAIRING_INPUT_MAX_BYTES {
        return Err(P2pPairingInputError::too_long());
    }

    // Step 3: scheme / raw invite dispatch.
    if trimmed
        .as_bytes()
        .get(..SCHEME_COLON_LEN)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"hermes-p2p:"))
    {
        return parse_link_trimmed(trimmed);
    }

    if allow_raw && trimmed.starts_with(INVITE_PREFIX) {
        return validate_inner_invite(trimmed, false);
    }

    Err(P2pPairingInputError::not_hermes(if allow_raw {
        "Not a Hermes pairing link or invite code."
    } else {
        "Not a Hermes pairing link."
    }))
}

/// Internal resolver shared with `redeem.rs` so any input previewed by `parse_p2p_pairing_input`
/// (pairing link or raw invite code) redeems identically.
pub(crate) fn parse_pairing_input_internal(
    input: &str,
) -> std::result::Result<(ParsedInvite, String, bool), P2pPairingInputError> {
    parse_internal(input, true)
}

fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Offline pairing input parser (link or raw invite code) evaluated at an explicit Unix timestamp
/// (seconds), exported to Swift and Kotlin for deterministic tests and fixed-clock validation.
#[uniffi::export]
pub fn parse_p2p_pairing_input_at(
    input: String,
    now_unix_secs: u64,
) -> std::result::Result<P2pPairingInput, P2pPairingInputError> {
    let (parsed, canonical_code, from_link) = parse_internal(&input, true)?;
    Ok(P2pPairingInput {
        secret: Arc::new(P2pInviteSecret::new(canonical_code)),
        preview: parsed.to_preview(now_unix_secs),
        from_link,
    })
}

/// Offline pairing input parser (link or raw invite code) exported to Swift and Kotlin for
/// in-app QR scanning, screenshot import, and paste validation.
#[uniffi::export]
pub fn parse_p2p_pairing_input(
    input: String,
) -> std::result::Result<P2pPairingInput, P2pPairingInputError> {
    parse_p2p_pairing_input_at(input, unix_now_secs())
}

/// Offline pairing link parser (links only; rejects raw invite codes as `NotHermes`) evaluated at
/// an explicit Unix timestamp (seconds), exported to Swift and Kotlin.
#[uniffi::export]
pub fn parse_p2p_pair_link_at(
    link: String,
    now_unix_secs: u64,
) -> std::result::Result<P2pPairingInput, P2pPairingInputError> {
    let (parsed, canonical_code, from_link) = parse_internal(&link, false)?;
    Ok(P2pPairingInput {
        secret: Arc::new(P2pInviteSecret::new(canonical_code)),
        preview: parsed.to_preview(now_unix_secs),
        from_link,
    })
}

/// Offline pairing link parser (links only; rejects raw invite codes as `NotHermes`) exported to
/// Swift and Kotlin for OS custom-scheme deep-link handlers.
#[uniffi::export]
pub fn parse_p2p_pair_link(
    link: String,
) -> std::result::Result<P2pPairingInput, P2pPairingInputError> {
    parse_p2p_pair_link_at(link, unix_now_secs())
}
