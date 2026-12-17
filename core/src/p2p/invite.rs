//! Invite code parser, validator, and encoder matching Appendix A byte-for-byte.
//!
//! Wire format:
//!   `hermes-p2p-v1:<base64url_nopad(compact JSON)>.<base64url_nopad(sha256("hermes-p2p-v1:" + body)[0..4])>`
//!
//! Security properties:
//! - Enforces total length <= 4096 before and after stripping ASCII whitespace (`[ \t\r\n\v\f]`).
//! - Verifies checksum in constant time BEFORE base64url decode or JSON parsing.
//! - Uses a strict RFC 8259 recursive-descent JSON parser rejecting BOM, duplicate keys at any
//!   nesting level, non-finite numbers, lone UTF-16 surrogates, and non-integer literals for `v`/`e`.
//! - Strictly validates known fields (`v`, `s`, `t`, `e`, optional `n`, optional `b`); ignores
//!   unknown fields for forward compatibility.
//! - Never prints or logs `t` or `auth`.

use std::collections::{HashMap, HashSet};
use std::fmt;

use icu_properties::{props::GeneralCategory, CodePointMapData};
use zeroize::Zeroizing;

use super::crypto::{
    base64url_decode_nopad, base64url_encode_nopad, ct_eq, derive_invite_keys,
    hex_decode_lower_fixed, hex_encode, sha256, short_key_fingerprint,
};

pub const INVITE_PREFIX: &str = "hermes-p2p-v1:";
pub const INVITE_VERSION: u64 = 1;
pub const MAX_INVITE_CHARS: usize = 4096;
pub const MAX_NAME_CHARS: usize = 64;
pub const MAX_LABEL_CHARS: usize = 128;
pub const MAX_BOOTSTRAP_ENTRIES: usize = 8;
pub const MAX_JSON_DEPTH: usize = 32;
pub const MAX_SAFE_INTEGER: u64 = (1u64 << 53) - 1;
/// Clock skew tolerance for UI expiry hint (Appendix A / Edge cases: +/- 60 s; server authoritative).
pub const CLOCK_SKEW_TOLERANCE_SECS: u64 = 60;

/// Machine-readable error class for invite parsing (matches Hermes canonical error codes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum P2pInviteErrorKind {
    TooLong,
    BadPrefix,
    BadFormat,
    BadChecksum,
    BadEncoding,
    BadJson,
    DuplicateKey,
    UnsupportedVersion,
    BadField,
}

impl P2pInviteErrorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::TooLong => "too_long",
            Self::BadPrefix => "bad_prefix",
            Self::BadFormat => "bad_format",
            Self::BadChecksum => "bad_checksum",
            Self::BadEncoding => "bad_encoding",
            Self::BadJson => "bad_json",
            Self::DuplicateKey => "duplicate_key",
            Self::UnsupportedVersion => "unsupported_version",
            Self::BadField => "bad_field",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum P2pInviteError {
    #[error("{message}")]
    TooLong { message: String },
    #[error("{message}")]
    BadPrefix { message: String },
    #[error("{message}")]
    BadFormat { message: String },
    #[error("{message}")]
    BadChecksum { message: String },
    #[error("{message}")]
    BadEncoding { message: String },
    #[error("{message}")]
    BadJson { message: String },
    #[error("{message}")]
    DuplicateKey { message: String },
    #[error("{message}")]
    UnsupportedVersion { message: String },
    #[error("{message}")]
    BadField { message: String },
}

impl P2pInviteError {
    fn new(kind: P2pInviteErrorKind, message: impl Into<String>) -> Self {
        let message = message.into();
        match kind {
            P2pInviteErrorKind::TooLong => Self::TooLong { message },
            P2pInviteErrorKind::BadPrefix => Self::BadPrefix { message },
            P2pInviteErrorKind::BadFormat => Self::BadFormat { message },
            P2pInviteErrorKind::BadChecksum => Self::BadChecksum { message },
            P2pInviteErrorKind::BadEncoding => Self::BadEncoding { message },
            P2pInviteErrorKind::BadJson => Self::BadJson { message },
            P2pInviteErrorKind::DuplicateKey => Self::DuplicateKey { message },
            P2pInviteErrorKind::UnsupportedVersion => Self::UnsupportedVersion { message },
            P2pInviteErrorKind::BadField => Self::BadField { message },
        }
    }

    pub fn kind(&self) -> P2pInviteErrorKind {
        match self {
            Self::TooLong { .. } => P2pInviteErrorKind::TooLong,
            Self::BadPrefix { .. } => P2pInviteErrorKind::BadPrefix,
            Self::BadFormat { .. } => P2pInviteErrorKind::BadFormat,
            Self::BadChecksum { .. } => P2pInviteErrorKind::BadChecksum,
            Self::BadEncoding { .. } => P2pInviteErrorKind::BadEncoding,
            Self::BadJson { .. } => P2pInviteErrorKind::BadJson,
            Self::DuplicateKey { .. } => P2pInviteErrorKind::DuplicateKey,
            Self::UnsupportedVersion { .. } => P2pInviteErrorKind::UnsupportedVersion,
            Self::BadField { .. } => P2pInviteErrorKind::BadField,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::TooLong { message }
            | Self::BadPrefix { message }
            | Self::BadFormat { message }
            | Self::BadChecksum { message }
            | Self::BadEncoding { message }
            | Self::BadJson { message }
            | Self::DuplicateKey { message }
            | Self::UnsupportedVersion { message }
            | Self::BadField { message } => message,
        }
    }
}

/// Parsed invite preview exported across UniFFI for offline UI validation (never contains secret `t` or `auth`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct P2pInvitePreview {
    /// Invite protocol version (`1`).
    pub version: u32,
    /// Derived 32-char lowercase hex invite id (`HKDF("id", 16)`), shown in `hermes-p2p [--instance NAME] list` and preview.
    pub invite_id: String,
    /// Target Hermes server's 64-hex public key.
    pub server_key: String,
    /// Short fingerprint of `server_key` (`abcd1234…ef56`).
    pub server_fingerprint: String,
    /// Derived 64-hex invite listener public key.
    pub listener_key: String,
    /// Expiry unix timestamp in seconds (hint only; server is authoritative).
    pub expires_at: u64,
    /// Optional human-readable name hint from the server (<= 64 chars).
    pub name_hint: Option<String>,
    /// Optional explicit bootstrap list; `None` means HyperDHT public defaults.
    pub bootstrap: Option<Vec<String>>,
    /// True when `expires_at + 60s < now` (advisory only; server is authoritative).
    pub likely_expired: bool,
}

/// Internal parsed invite holding the derived secrets (never logged or returned across FFI).
pub struct ParsedInvite {
    pub version: u32,
    pub invite_id: String,
    pub server_key: String,
    pub listener_key: String,
    pub listener_seed: Zeroizing<[u8; 32]>,
    pub auth: Zeroizing<[u8; 32]>,
    pub auth_sha256: String,
    pub secret_t: Zeroizing<[u8; 32]>,
    pub expires_at: u64,
    pub name_hint: Option<String>,
    pub bootstrap: Option<Vec<String>>,
}

impl fmt::Debug for ParsedInvite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParsedInvite")
            .field("version", &self.version)
            .field("invite_id", &self.invite_id)
            .field("server_key", &self.server_key)
            .field("listener_key", &self.listener_key)
            .field("expires_at", &self.expires_at)
            .field("name_hint", &self.name_hint)
            .field("bootstrap", &self.bootstrap)
            .field("secrets", &"<redacted>")
            .finish()
    }
}

impl ParsedInvite {
    pub fn to_preview(&self, now_unix_secs: u64) -> P2pInvitePreview {
        let likely_expired = self
            .expires_at
            .saturating_add(CLOCK_SKEW_TOLERANCE_SECS)
            < now_unix_secs;
        P2pInvitePreview {
            version: self.version,
            invite_id: self.invite_id.clone(),
            server_fingerprint: short_key_fingerprint(&self.server_key),
            server_key: self.server_key.clone(),
            listener_key: self.listener_key.clone(),
            expires_at: self.expires_at,
            name_hint: self.name_hint.clone(),
            bootstrap: self.bootstrap.clone(),
            likely_expired,
        }
    }

    pub fn auth_b64u(&self) -> Zeroizing<String> {
        Zeroizing::new(base64url_encode_nopad(&self.auth[..]))
    }
}

/// Shared Appendix A printable character rule: reject Unicode General Categories
/// `Cc`, `Cf`, `Cs`, `Co`, `Cn`, `Zl`, `Zp`, and non-ASCII `Zs` (space separators other than U+0020).
pub fn is_forbidden_text_char(c: char) -> bool {
    let gc = CodePointMapData::<GeneralCategory>::new().get(c);
    matches!(
        gc,
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::Surrogate
            | GeneralCategory::PrivateUse
            | GeneralCategory::Unassigned
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
    ) || (gc == GeneralCategory::SpaceSeparator && c != ' ')
}

/// Sanitise a server-assigned device label for local storage and UI display.
/// Strips forbidden characters, trims ASCII spaces, and caps length at `MAX_LABEL_CHARS`.
pub fn sanitise_device_label(label: &str) -> Option<String> {
    let filtered: String = label
        .chars()
        .filter(|&c| !is_forbidden_text_char(c))
        .collect();
    let trimmed = filtered.trim_matches(' ');
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_LABEL_CHARS).collect())
}

/// Validate one bootstrap entry in the sidecar grammar (`host:port` or `ipv4@host:port`).
/// Mirrors `p2p-sidecar/invite.mjs` `parseBootstrapSpec` and `lib/p2p.py` `parse_bootstrap_spec`.
pub fn validate_bootstrap_spec(spec: &str) -> bool {
    if spec.is_empty()
        || !spec.is_ascii()
        || spec.bytes().any(|b| b < 0x21 || b == 0x7f)
    {
        return false;
    }
    let Some((host_part, port_str)) = spec.rsplit_once(':') else {
        return false;
    };
    if host_part.is_empty()
        || port_str.is_empty()
        || port_str.len() > 5
        || !port_str.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let Ok(port) = port_str.parse::<u32>() else {
        return false;
    };
    if !(1..=65535).contains(&port) {
        return false;
    }
    if let Some((ip_part, host_only)) = host_part.split_once('@') {
        if host_only.contains('@') {
            return false;
        }
        return is_strict_ipv4(ip_part) && is_valid_host(host_only);
    }
    is_strict_ipv4(host_part) || is_valid_host(host_part)
}

/// Strict dotted-quad IPv4 (`0..=255`, no leading zeros like `01`, matches `IPV4_RE`).
fn is_strict_ipv4(s: &str) -> bool {
    let mut count = 0;
    for part in s.split('.') {
        count += 1;
        if count > 4 || part.is_empty() || part.len() > 3 {
            return false;
        }
        if part.len() > 1 && part.starts_with('0') {
            return false;
        }
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(n) = part.parse::<u16>() else {
            return false;
        };
        if n > 255 {
            return false;
        }
    }
    count == 4
}

/// Matches `HOST_RE = /^[A-Za-z0-9](?:[A-Za-z0-9.-]{0,251}[A-Za-z0-9])?$/`.
fn is_valid_host(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 253 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'.' || *b == b'-')
}

/// Validate a bootstrap list (explicit list: 1..=8 entries, each valid).
pub fn validate_bootstrap_list(list: &[String]) -> std::result::Result<(), P2pInviteError> {
    if list.is_empty() || list.len() > MAX_BOOTSTRAP_ENTRIES {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadField,
            format!(
                "bootstrap list must contain 1 to {MAX_BOOTSTRAP_ENTRIES} entries"
            ),
        ));
    }
    for entry in list {
        if !validate_bootstrap_spec(entry) {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadField,
                format!("invalid bootstrap entry: {entry:?}"),
            ));
        }
    }
    Ok(())
}

/// Validate an optional invite name hint (`1..=64` Unicode scalar values, printable per Appendix A, non-blank).
pub fn validate_name_hint(name: &str) -> std::result::Result<(), P2pInviteError> {
    if name.chars().any(is_forbidden_text_char) {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadField,
            "name hint must contain only printable non-control characters",
        ));
    }
    let len = name.chars().count();
    if len == 0 || len > MAX_NAME_CHARS || name.trim_matches(' ').is_empty() {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadField,
            format!("name hint must be 1 to {MAX_NAME_CHARS} non-empty characters"),
        ));
    }
    Ok(())
}

/// Encode an invite code according to Appendix A (used in tests and cross-repo checks).
pub fn encode_invite_code(
    server_key_hex: &str,
    secret_t: &[u8; 32],
    expires_at: u64,
    name_hint: Option<&str>,
    bootstrap: Option<&[String]>,
) -> std::result::Result<(String, String), P2pInviteError> {
    if hex_decode_lower_fixed::<32>(server_key_hex).is_none() {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadField,
            "server key must be 64 lowercase hex characters",
        ));
    }
    if expires_at == 0 || expires_at > MAX_SAFE_INTEGER {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadField,
            "expiry must be a positive safe unix timestamp",
        ));
    }
    if let Some(n) = name_hint {
        validate_name_hint(n)?;
    }
    if let Some(b) = bootstrap {
        validate_bootstrap_list(b)?;
    }
    let t_b64u = base64url_encode_nopad(secret_t);
    // Compact JSON in exact key order: v, s, t, e, n, b (omitting absent optional fields).
    let mut json = String::with_capacity(256);
    json.push_str("{\"v\":1,\"s\":");
    json.push_str(&serde_json::to_string(server_key_hex).unwrap());
    json.push_str(",\"t\":");
    json.push_str(&serde_json::to_string(&t_b64u).unwrap());
    json.push_str(",\"e\":");
    json.push_str(&expires_at.to_string());
    if let Some(n) = name_hint {
        json.push_str(",\"n\":");
        json.push_str(&serde_json::to_string(n).unwrap());
    }
    if let Some(b) = bootstrap {
        json.push_str(",\"b\":");
        json.push_str(&serde_json::to_string(b).unwrap());
    }
    json.push('}');

    let code = wrap_invite_payload_json(&json);
    if code.len() > MAX_INVITE_CHARS {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::TooLong,
            "encoded invite exceeds 4096 characters",
        ));
    }
    Ok((json, code))
}

/// Wrap raw payload JSON bytes into `hermes-p2p-v1:<body>.<checksum>` (useful for negative test vectors too).
pub fn wrap_invite_payload_json(payload_json: &str) -> String {
    let body = base64url_encode_nopad(payload_json.as_bytes());
    let checksum = invite_checksum(&body);
    format!("{INVITE_PREFIX}{body}.{checksum}")
}

fn invite_checksum(body: &str) -> String {
    let mut input = Vec::with_capacity(INVITE_PREFIX.len() + body.len());
    input.extend_from_slice(INVITE_PREFIX.as_bytes());
    input.extend_from_slice(body.as_bytes());
    let digest = sha256(&input);
    base64url_encode_nopad(&digest[..4])
}

fn is_b64url_nopad_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

// MARK: - Strict RFC 8259 JSON parser (matching Hermes Python/JS invite codecs)

#[derive(Debug)]
#[allow(dead_code)]
enum StrictJsonValue {
    Null,
    Bool(bool),
    /// Exact integer literal matching `^-?(?:0|[1-9][0-9]*)$` (preserves arbitrarily huge integers).
    IntLiteral(String),
    /// Finite floating-point / exponent JSON number (never accepted for strict integer fields `v`/`e`).
    Float(f64),
    String(String),
    Array(Vec<StrictJsonValue>),
    Object(HashMap<String, StrictJsonValue>),
}

struct StrictJsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    dup_key: Option<String>,
}

impl<'a> StrictJsonParser<'a> {
    fn parse(src: &'a str) -> std::result::Result<StrictJsonValue, P2pInviteError> {
        let mut p = Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            dup_key: None,
        };
        p.skip_ws();
        let val = p.parse_value(0, false)?;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadJson,
                "Invite code payload has trailing data.",
            ));
        }
        // Strict JSON value validity (`bad_json`) takes precedence over `duplicate_key`,
        // while `duplicate_key` at any depth takes precedence over root-type and field checks.
        if let Some(key) = p.dup_key {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::DuplicateKey,
                format!("Invite code JSON contains duplicate key \"{key}\"."),
            ));
        }
        Ok(val)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn parse_value(
        &mut self,
        depth: usize,
        allow_bigint: bool,
    ) -> std::result::Result<StrictJsonValue, P2pInviteError> {
        if self.pos >= self.bytes.len() {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadJson,
                "Unexpected end of JSON payload.",
            ));
        }
        match self.bytes[self.pos] {
            b'{' => self.parse_object(depth),
            b'[' => self.parse_array(depth),
            b'"' => self.parse_string().map(StrictJsonValue::String),
            b't' if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(StrictJsonValue::Bool(true))
            }
            b'f' if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(StrictJsonValue::Bool(false))
            }
            b'n' if self.bytes[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(StrictJsonValue::Null)
            }
            b'-' | b'0'..=b'9' => self.parse_number(allow_bigint),
            _ => Err(P2pInviteError::new(
                P2pInviteErrorKind::BadJson,
                "Unexpected token in invite JSON payload.",
            )),
        }
    }

    fn parse_object(
        &mut self,
        depth: usize,
    ) -> std::result::Result<StrictJsonValue, P2pInviteError> {
        if depth > MAX_JSON_DEPTH {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadJson,
                "Invite JSON nesting too deep.",
            ));
        }
        self.pos += 1; // '{'
        self.skip_ws();
        let mut obj = HashMap::new();
        let mut seen = HashSet::new();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'}' {
            self.pos += 1;
            return Ok(StrictJsonValue::Object(obj));
        }
        loop {
            self.skip_ws();
            if self.pos >= self.bytes.len() || self.bytes[self.pos] != b'"' {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::BadJson,
                    "Expected object key string in invite JSON.",
                ));
            }
            let key = self.parse_string()?;
            if !seen.insert(key.clone()) && self.dup_key.is_none() {
                self.dup_key = Some(key.clone());
            }
            self.skip_ws();
            if self.pos >= self.bytes.len() || self.bytes[self.pos] != b':' {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::BadJson,
                    "Expected ':' after object key in invite JSON.",
                ));
            }
            self.pos += 1;
            self.skip_ws();
            // Allow arbitrarily large integer literals on top-level `v` and `e` so version checks
            // return `unsupported_version` and out-of-range expiry integers return `bad_field`.
            // Float literals (e.g. `1.0`) are kept as `StrictJsonValue::Float` so `duplicate_key`
            // takes precedence over field-type validation across the whole JSON object.
            let allow_bigint = depth == 0 && (key == "v" || key == "e");
            let val = self.parse_value(depth + 1, allow_bigint)?;
            obj.insert(key, val);
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::BadJson,
                    "Unterminated JSON object in invite payload.",
                ));
            }
            match self.bytes[self.pos] {
                b'}' => {
                    self.pos += 1;
                    return Ok(StrictJsonValue::Object(obj));
                }
                b',' => self.pos += 1,
                _ => {
                    return Err(P2pInviteError::new(
                        P2pInviteErrorKind::BadJson,
                        "Expected ',' or '}' in invite JSON object.",
                    ));
                }
            }
        }
    }

    fn parse_array(
        &mut self,
        depth: usize,
    ) -> std::result::Result<StrictJsonValue, P2pInviteError> {
        if depth > MAX_JSON_DEPTH {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadJson,
                "Invite JSON nesting too deep.",
            ));
        }
        self.pos += 1; // '['
        self.skip_ws();
        let mut arr = Vec::new();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b']' {
            self.pos += 1;
            return Ok(StrictJsonValue::Array(arr));
        }
        loop {
            self.skip_ws();
            arr.push(self.parse_value(depth + 1, false)?);
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::BadJson,
                    "Unterminated JSON array in invite payload.",
                ));
            }
            match self.bytes[self.pos] {
                b']' => {
                    self.pos += 1;
                    return Ok(StrictJsonValue::Array(arr));
                }
                b',' => self.pos += 1,
                _ => {
                    return Err(P2pInviteError::new(
                        P2pInviteErrorKind::BadJson,
                        "Expected ',' or ']' in invite JSON array.",
                    ));
                }
            }
        }
    }

    fn parse_hex4(&mut self) -> std::result::Result<u16, P2pInviteError> {
        if self.pos + 4 > self.bytes.len() {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadJson,
                "Truncated unicode escape in JSON string.",
            ));
        }
        let mut val = 0u16;
        for &b in &self.bytes[self.pos..self.pos + 4] {
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => {
                    return Err(P2pInviteError::new(
                        P2pInviteErrorKind::BadJson,
                        "Invalid hex digit in JSON unicode escape.",
                    ));
                }
            };
            val = (val << 4) | d;
        }
        self.pos += 4;
        Ok(val)
    }

    fn parse_string(&mut self) -> std::result::Result<String, P2pInviteError> {
        if self.pos >= self.bytes.len() || self.bytes[self.pos] != b'"' {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadJson,
                "Expected JSON string.",
            ));
        }
        self.pos += 1; // opening '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b < 0x20 {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::BadJson,
                    "Unescaped control character in JSON string.",
                ));
            }
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return Err(P2pInviteError::new(
                        P2pInviteErrorKind::BadJson,
                        "Unterminated escape in JSON string.",
                    ));
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // High surrogate MUST be followed by \u<low surrogate>.
                            if self.pos + 2 > self.bytes.len()
                                || self.bytes[self.pos] != b'\\'
                                || self.bytes[self.pos + 1] != b'u'
                            {
                                return Err(P2pInviteError::new(
                                    P2pInviteErrorKind::BadJson,
                                    "Lone high surrogate in JSON string.",
                                ));
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(P2pInviteError::new(
                                    P2pInviteErrorKind::BadJson,
                                    "Invalid surrogate pair in JSON string.",
                                ));
                            }
                            let cp = 0x10000
                                + ((((code - 0xD800) as u32) << 10) | ((low - 0xDC00) as u32));
                            let ch = char::from_u32(cp).ok_or_else(|| {
                                P2pInviteError::new(
                                    P2pInviteErrorKind::BadJson,
                                    "Invalid Unicode scalar value in surrogate pair.",
                                )
                            })?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err(P2pInviteError::new(
                                P2pInviteErrorKind::BadJson,
                                "Lone low surrogate in JSON string.",
                            ));
                        } else {
                            let ch = char::from_u32(code as u32).ok_or_else(|| {
                                P2pInviteError::new(
                                    P2pInviteErrorKind::BadJson,
                                    "Invalid Unicode escape in JSON string.",
                                )
                            })?;
                            out.push(ch);
                        }
                    }
                    _ => {
                        return Err(P2pInviteError::new(
                            P2pInviteErrorKind::BadJson,
                            "Invalid escape sequence in JSON string.",
                        ));
                    }
                }
            } else {
                // Valid UTF-8 scalar from `self.src`
                let ch = self.src[self.pos..].chars().next().ok_or_else(|| {
                    P2pInviteError::new(P2pInviteErrorKind::BadJson, "Unexpected end of string.")
                })?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(P2pInviteError::new(
            P2pInviteErrorKind::BadJson,
            "Unterminated JSON string in invite payload.",
        ))
    }

    fn parse_number(
        &mut self,
        allow_bigint: bool,
    ) -> std::result::Result<StrictJsonValue, P2pInviteError> {
        let start = self.pos;
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'-' {
            self.pos += 1;
        }
        if self.pos >= self.bytes.len() {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadJson,
                "Invalid JSON number.",
            ));
        }
        match self.bytes[self.pos] {
            b'0' => self.pos += 1,
            b'1'..=b'9' => {
                self.pos += 1;
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::BadJson,
                    "Invalid JSON number.",
                ));
            }
        }

        let mut is_float = false;
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
            is_float = true;
            self.pos += 1;
            let frac_start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::BadJson,
                    "Invalid fractional JSON number.",
                ));
            }
        }
        if self.pos < self.bytes.len()
            && (self.bytes[self.pos] == b'e' || self.bytes[self.pos] == b'E')
        {
            is_float = true;
            self.pos += 1;
            if self.pos < self.bytes.len()
                && (self.bytes[self.pos] == b'+' || self.bytes[self.pos] == b'-')
            {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::BadJson,
                    "Invalid exponent in JSON number.",
                ));
            }
        }

        let raw = &self.src[start..self.pos];
        if is_float {
            let val: f64 = raw.parse().map_err(|_| {
                P2pInviteError::new(P2pInviteErrorKind::BadJson, "Invalid JSON number.")
            })?;
            if !val.is_finite() {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::BadJson,
                    "Non-finite JSON number.",
                ));
            }
            return Ok(StrictJsonValue::Float(val));
        }

        if !allow_bigint {
            let as_f64: f64 = raw.parse().map_err(|_| {
                P2pInviteError::new(P2pInviteErrorKind::BadJson, "Invalid JSON integer.")
            })?;
            if !as_f64.is_finite() {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::BadJson,
                    "Non-finite JSON number.",
                ));
            }
        }
        Ok(StrictJsonValue::IntLiteral(raw.to_owned()))
    }
}

/// Parse and strictly validate an invite code according to Appendix A.
pub fn parse_invite_internal(raw: &str) -> std::result::Result<ParsedInvite, P2pInviteError> {
    if !raw.is_ascii() {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadEncoding,
            "Invite code contains non-ASCII characters.",
        ));
    }
    if raw.len() > MAX_INVITE_CHARS {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::TooLong,
            "Invite code is too long (maximum 4096 characters).",
        ));
    }
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'))
        .collect();
    if cleaned.len() > MAX_INVITE_CHARS {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::TooLong,
            "Invite code is too long (maximum 4096 characters).",
        ));
    }
    let Some(rest) = cleaned.strip_prefix(INVITE_PREFIX) else {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadPrefix,
            "Invite code must start with \"hermes-p2p-v1:\".",
        ));
    };
    let Some((body, checksum_str)) = rest.rsplit_once('.') else {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadFormat,
            "Invite code is incomplete (missing checksum separator).",
        ));
    };
    if body.is_empty() {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadFormat,
            "Invite code payload is empty.",
        ));
    }
    if checksum_str.len() != 6 || !checksum_str.bytes().all(is_b64url_nopad_char) {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadFormat,
            "Invite code checksum must be 6 base64url characters.",
        ));
    }
    if !body.is_ascii() {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadEncoding,
            "Invite code payload contains non-ASCII characters.",
        ));
    }

    // Verify checksum in constant time BEFORE base64url decoding or JSON parsing.
    let expected_checksum = invite_checksum(body);
    if !ct_eq(checksum_str.as_bytes(), expected_checksum.as_bytes()) {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadChecksum,
            "Invite code checksum does not match — check for a copy or paste error.",
        ));
    }

    let payload_bytes = base64url_decode_nopad(body).ok_or_else(|| {
        P2pInviteError::new(
            P2pInviteErrorKind::BadEncoding,
            "Invite code payload is not valid base64url.",
        )
    })?;
    let payload_str = std::str::from_utf8(&payload_bytes).map_err(|_| {
        P2pInviteError::new(
            P2pInviteErrorKind::BadEncoding,
            "Invite code payload is not valid UTF-8.",
        )
    })?;

    let parsed_val = StrictJsonParser::parse(payload_str)?;
    let StrictJsonValue::Object(obj) = parsed_val else {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadJson,
            "Invite code payload must be a JSON object.",
        ));
    };

    // Field `v`: exact integer literal 1 (arbitrarily huge integer literals -> UnsupportedVersion).
    let v_val = obj.get("v").ok_or_else(|| {
        P2pInviteError::new(
            P2pInviteErrorKind::BadField,
            "Invite code is missing version field \"v\".",
        )
    })?;
    match v_val {
        StrictJsonValue::IntLiteral(lit) => {
            if lit != "1" {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::UnsupportedVersion,
                    format!("Unsupported invite code version {lit}; update the app to use it."),
                ));
            }
        }
        _ => {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadField,
                "Invite code version \"v\" must be an integer.",
            ));
        }
    }

    // Field `s`: 64 lowercase hex chars.
    let s_str = match obj.get("s") {
        Some(StrictJsonValue::String(s)) => s.as_str(),
        _ => {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadField,
                "Invite code is missing server key \"s\".",
            ));
        }
    };
    if hex_decode_lower_fixed::<32>(s_str).is_none() {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadField,
            "Invite code server key \"s\" must be 64 lowercase hex characters.",
        ));
    }

    // Field `t`: 43-char canonical base64url-nopad decoding to 32 bytes.
    let t_str = match obj.get("t") {
        Some(StrictJsonValue::String(t)) => t.as_str(),
        _ => {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadField,
                "Invite code is missing secret \"t\".",
            ));
        }
    };
    if t_str.len() != 43 {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadField,
            "Invite code secret \"t\" has invalid length.",
        ));
    }
    let t_bytes = base64url_decode_nopad(t_str).ok_or_else(|| {
        P2pInviteError::new(
            P2pInviteErrorKind::BadField,
            "Invite code secret \"t\" is not valid base64url.",
        )
    })?;
    if t_bytes.len() != 32 {
        return Err(P2pInviteError::new(
            P2pInviteErrorKind::BadField,
            "Invite code secret \"t\" must decode to 32 bytes.",
        ));
    }
    let mut secret_t = Zeroizing::new([0u8; 32]);
    secret_t.copy_from_slice(&t_bytes);

    // Field `e`: positive safe integer unix timestamp (`1 <= e <= 2^53 - 1`).
    let expires_at = match obj.get("e") {
        Some(StrictJsonValue::IntLiteral(lit)) => {
            let v = lit.parse::<u64>().map_err(|_| {
                P2pInviteError::new(
                    P2pInviteErrorKind::BadField,
                    "Invite code expiry \"e\" must be a positive safe integer.",
                )
            })?;
            if v == 0 || v > MAX_SAFE_INTEGER {
                return Err(P2pInviteError::new(
                    P2pInviteErrorKind::BadField,
                    "Invite code expiry \"e\" must be a positive safe integer.",
                ));
            }
            v
        }
        _ => {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadField,
                "Invite code expiry \"e\" must be a positive integer.",
            ));
        }
    };

    // Optional field `n`: name hint (1..=64 printable Unicode scalars per Appendix A).
    let name_hint = match obj.get("n") {
        None => None,
        Some(StrictJsonValue::String(n)) => {
            validate_name_hint(n)?;
            Some(n.clone())
        }
        Some(_) => {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadField,
                "Invite code name hint \"n\" must be a string.",
            ));
        }
    };

    // Optional field `b`: array of 1..=8 bootstrap specs in sidecar grammar.
    let bootstrap = match obj.get("b") {
        None => None,
        Some(StrictJsonValue::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let StrictJsonValue::String(s) = item else {
                    return Err(P2pInviteError::new(
                        P2pInviteErrorKind::BadField,
                        "Invite code bootstrap entries must be strings.",
                    ));
                };
                out.push(s.clone());
            }
            validate_bootstrap_list(&out)?;
            Some(out)
        }
        Some(_) => {
            return Err(P2pInviteError::new(
                P2pInviteErrorKind::BadField,
                "Invite code bootstrap list \"b\" must be an array of strings.",
            ));
        }
    };

    // Unknown optional fields are intentionally ignored (Appendix A).

    let derived = derive_invite_keys(&secret_t).map_err(|e| {
        P2pInviteError::new(P2pInviteErrorKind::BadEncoding, e.to_string())
    })?;

    Ok(ParsedInvite {
        version: INVITE_VERSION as u32,
        invite_id: hex_encode(&derived.id),
        server_key: s_str.to_owned(),
        listener_key: hex_encode(&derived.listener_public_key),
        listener_seed: derived.listener_seed,
        auth: derived.auth,
        auth_sha256: hex_encode(&derived.auth_sha256),
        secret_t,
        expires_at,
        name_hint,
        bootstrap,
    })
}

/// Offline invite parser evaluated at an explicit Unix timestamp (seconds), exported to Swift and
/// Kotlin for deterministic tests and fixed-clock validation.
#[uniffi::export]
pub fn parse_p2p_invite_at(
    code: String,
    now_unix_secs: u64,
) -> std::result::Result<P2pInvitePreview, P2pInviteError> {
    let parsed = parse_invite_internal(&code)?;
    Ok(parsed.to_preview(now_unix_secs))
}

/// Offline invite parser exported to Swift and Kotlin for live paste-sheet preview & validation.
/// Returns metadata and derived public identifiers only — never exposes the invite secret or auth token.
#[uniffi::export]
pub fn parse_p2p_invite(code: String) -> std::result::Result<P2pInvitePreview, P2pInviteError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    parse_p2p_invite_at(code, now)
}
