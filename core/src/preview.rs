//! Where a `preview.open` target (`tools/open_preview_tool.py`; contract `PreviewOpenPayload`)
//! can be shown from this Mac.
//!
//! The agent names URLs as the gateway host sees them, so its `localhost:5173` is the *gateway
//! host's* loopback. Desktop asks its Electron main process to forward such a port through the
//! SSH connection behind the gateway (`lib/preview-reach.ts`, `electron/main.ts`
//! `reachablePreviewUrl`), and otherwise loads the URL as given. Loading it as given would show
//! this Mac's own `localhost`, a different machine, so here a loopback URL is either forwarded
//! (SSH gateways), loaded as is (a gateway whose own endpoint is this Mac's loopback), or reported
//! unreachable. Paths become read-only Files views over the gateway's `/api/fs`.

use std::collections::HashSet;

use url::Url;

use crate::models::{GatewayConfig, ProjectInfo, ProjectNode};
use crate::workspace::{confine, normalize_host_path, workspace_contains, workspace_relative_path};

/// Private WebKit scheme used to serve confined gateway files to the Preview pane (desktop/iOS).
pub const PREVIEW_SCHEME: &str = "angelos-preview";

/// Reserved RFC 6761 `.invalid` apex and suffix used for per-tab synthetic HTTPS origins on
/// Android (`https://<token>.angelos-preview.invalid/...`). Never resolves in DNS.
pub const PREVIEW_SYNTHETIC_HOST_APEX: &str = "angelos-preview.invalid";
pub const PREVIEW_SYNTHETIC_HOST_SUFFIX: &str = ".angelos-preview.invalid";

/// Content-Security-Policy header applied to every file-preview response (`angelos-preview://`
/// and `https://<token>.angelos-preview.invalid`).
/// Keeps JavaScript on for agent-built pages and allows `https:` CDN scripts, styles, fonts and
/// images while blocking fetch/XHR exfiltration (`connect-src 'self'`), frames (`frame-src 'none'`),
/// objects (`object-src 'none'`), and form posts (`form-action 'none'`).
pub const PREVIEW_FILE_CSP: &str = concat!(
    "default-src 'self' data: blob:; ",
    "script-src 'self' https: data: blob: 'unsafe-inline'; ",
    "style-src 'self' https: data: blob: 'unsafe-inline'; ",
    "img-src 'self' https: data: blob:; ",
    "font-src 'self' https: data: blob:; ",
    "media-src 'self' data: blob:; ",
    "connect-src 'self'; ",
    "frame-src 'none'; ",
    "object-src 'none'; ",
    "form-action 'none'; ",
    "base-uri 'self'"
);

/// Builds the exact `Content-Security-Policy` header string for file-preview responses.
#[uniffi::export]
pub fn preview_file_csp() -> String {
    PREVIEW_FILE_CSP.to_owned()
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum PreviewTarget {
    /// A web page. Load `url` and keep navigation inside `origin`. With `forward_port`, the page
    /// sits on the gateway host's loopback port of that number: forward it through the gateway's
    /// SSH or P2P connection first (`forward_preview`) and load `preview_forwarded_url(url, <local port>)`
    /// instead. No `Host` header rewriting is performed, so dev servers with strict custom host
    /// allowlists must accept `127.0.0.1` (e.g., Vite `--host` / `server.allowedHosts`).
    Web { url: String, origin: String, forward_port: Option<u16> },
    /// A file on the gateway host, shown read-only through `/api/fs`.
    File { path: String },
    /// A page on the gateway host's loopback that this Mac has no route to.
    Unreachable { url: String, reason: String },
    /// A plain-`http` page off the loopback. App Transport Security keeps the web view from loading
    /// it (only local networking is exempt), so it is offered to the browser, on the user's click.
    External { url: String, reason: String },
    /// Not something the preview shows (another scheme, a path relative to an unknown folder).
    Unsupported { target: String, reason: String },
}

fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "::1"
        || host == "0.0.0.0"
        || host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// Whether `url` is an `http(s)` URL with a loopback host and no userinfo.
pub fn is_loopback_http_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.username().is_empty()
            && u.password().is_none()
            && u.host_str().is_some_and(is_loopback_host)
    })
}

fn gateway_endpoint_loopback_port(gateway: &GatewayConfig) -> Option<u16> {
    if gateway.is_p2p() {
        return None;
    }
    let url = crate::client::websocket_url(&gateway.endpoint).ok()?;
    if !url.host_str().is_some_and(is_loopback_host) {
        return None;
    }
    url.port_or_known_default().filter(|p| *p != 0)
}

/// Loopback ports reserved by configured gateways (their loopback endpoints and SSH API ports)
/// plus any runtime-discovered API/tunnel ports. Web preview tabs refuse these ports so a guest
/// page can never load the gateway's own API or token-injecting dashboard.
pub fn reserved_gateway_ports(gateways: &[GatewayConfig], discovered: &[u16]) -> HashSet<u16> {
    let mut ports: HashSet<u16> = discovered.iter().copied().filter(|&p| p != 0).collect();
    for gw in gateways {
        if gw.is_ssh() { ports.insert(gw.remote_port()); }
        if let Some(port) = gateway_endpoint_loopback_port(gw) { ports.insert(port); }
    }
    ports
}

/// Whether `url` targets any configured gateway's API/dashboard port (loopback) or HTTP origin
/// (remote), which must never be opened inside a guest web preview tab.
#[uniffi::export]
pub fn is_reserved_gateway_web_url(url: String, gateways: Vec<GatewayConfig>, discovered: Vec<u16>) -> bool {
    let Ok(parsed) = Url::parse(&url) else { return false };
    if !matches!(parsed.scheme(), "http" | "https") { return false; }
    if parsed.host_str().is_some_and(is_loopback_host) {
        return parsed.port_or_known_default().is_some_and(|p| reserved_gateway_ports(&gateways, &discovered).contains(&p));
    }
    let target_origin = parsed.origin().ascii_serialization();
    gateways.iter().filter(|gw| !gw.is_p2p() && !gw.is_ssh()).any(|gw| {
        crate::client::websocket_url(&gw.endpoint).ok().map(|ws| crate::http::http_base(&ws).origin().ascii_serialization()).as_deref()
            == Some(target_origin.as_str())
    })
}

/// The user marked this direct gateway as running on this Mac (Gateway Settings). A loopback
/// endpoint alone proves nothing: it is often an `ssh -L` or a VM / container port forward.
fn gateway_is_local(gateway: &GatewayConfig) -> bool {
    !gateway.is_ssh() && !gateway.is_p2p() && gateway.runs_on_this_mac
}

fn bare_host(s: &str) -> &str {
    let head = s.split(['/', '?', '#']).next().unwrap_or(s);
    if let Some(bracketed) = head.strip_prefix('[') {
        if let Some(end) = bracketed.find(']') {
            let after = &bracketed[end + 1..];
            if after.is_empty()
                || after
                    .strip_prefix(':')
                    .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
            {
                return &head[..end + 2];
            }
        }
    }
    head.rsplit_once(':')
        .filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty())
        .map(|(h, _)| h)
        .unwrap_or(head)
}

fn looks_like_host(s: &str) -> bool {
    let host = bare_host(s);
    if host.eq_ignore_ascii_case("[::1]") {
        return true;
    }
    !host.is_empty()
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && (host.eq_ignore_ascii_case("localhost") || host.contains('.'))
        && !host.starts_with('.')
}

/// Resolve a target that already has **file provenance** (e.g., a tool argument, `MEDIA:` card,
/// artifact scan file, or Markdown file link). Bare names like `index-v7.19.html` always resolve
/// against `cwd` and are never interpreted as hostnames. `file:` and other URI schemes are
/// rejected so untrusted transcript provenance can never address the local disk.
#[uniffi::export]
pub fn resolve_preview_file_target(raw: String, cwd: Option<String>) -> PreviewTarget {
    let target = raw.trim().to_owned();
    let unsupported = |reason: &str| PreviewTarget::Unsupported { target: target.clone(), reason: reason.into() };
    if target.is_empty() {
        return unsupported("The preview named nothing to open.");
    }
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("file:")
        || lower.contains("://")
        || lower.starts_with("javascript:")
        || lower.starts_with("data:")
        || lower.starts_with("about:")
    {
        return unsupported("Only gateway host file paths can be opened from file provenance.");
    }
    if target.starts_with('/')
        || target.starts_with('\\')
        || (target.len() > 2 && target.as_bytes()[1] == b':' && target.as_bytes()[0].is_ascii_alphabetic())
    {
        return file_target(&target, &target);
    }
    if target.starts_with("~/") || target.starts_with("~\\") {
        return unsupported("Home-relative paths are not resolved automatically.");
    }
    match cwd.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        Some(cwd) => file_target(&format!("{}/{}", cwd.trim_end_matches('/'), target.trim_start_matches("./")), &target),
        None => unsupported("A relative path needs the session's folder, which is not known yet."),
    }
}

/// Anchor a chat-approved file link to its Markdown document on the gateway.
#[uniffi::export]
pub fn resolve_markdown_file_link(document: String, link: String) -> Option<String> {
    let (parent, _) = document.rsplit_once('/')?;
    let folder = if parent.is_empty() { "/" } else { parent };
    let bare = link.split(['?', '#']).next()?;
    if bare.split('/').any(|part| part == "..") { return None; }
    match resolve_preview_file_target(bare.into(), Some(folder.into())) {
        PreviewTarget::File { path } => Some(path),
        _ => None,
    }
}

/// Resolve what `preview.open` named. `cwd` (the session's folder on the gateway host) anchors a
/// relative path.
#[uniffi::export]
pub fn resolve_preview_target(raw: String, cwd: Option<String>, gateway: GatewayConfig) -> PreviewTarget {
    let target = raw.trim().to_owned();
    let unsupported = |reason: &str| PreviewTarget::Unsupported { target: target.clone(), reason: reason.into() };
    if target.is_empty() {
        return unsupported("The preview named nothing to open.");
    }
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("file:") {
        return match Url::parse(&target).ok().and_then(|u| u.to_file_path_lossy()) {
            Some(path) => file_target(&path, &target),
            None => unsupported("Not a usable file URL."),
        };
    }
    if target.starts_with('/') || target.starts_with('\\') || (target.len() > 2 && target.as_bytes()[1] == b':' && target.as_bytes()[0].is_ascii_alphabetic()) {
        return file_target(&target, &target);
    }
    let candidate = if lower.starts_with("http://") || lower.starts_with("https://") {
        target.clone()
    } else if lower.contains("://") || lower.starts_with("javascript:") || lower.starts_with("data:") || lower.starts_with("about:") {
        return unsupported("Only web pages (http, https) and files are previewed.");
    } else if looks_like_host(&target) {
        let host = bare_host(&target);
        let scheme = if is_loopback_host(host) { "http" } else { "https" };
        format!("{scheme}://{target}")
    } else {
        return match cwd.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            Some(cwd) => file_target(&format!("{}/{}", cwd.trim_end_matches('/'), target.trim_start_matches("./")), &target),
            None => unsupported("A relative path needs the session's folder, which is not known yet."),
        };
    };
    let Ok(mut url) = Url::parse(&candidate) else { return unsupported("Not a usable web address.") };
    let Some(host) = url.host_str().map(str::to_owned) else { return unsupported("The web address names no host.") };
    if is_synthetic_preview_host(&host) {
        return unsupported("Reserved preview addresses cannot be opened directly.");
    }
    if !is_loopback_host(&host) {
        if url.scheme() == "http" {
            return PreviewTarget::External {
                url: url.to_string(),
                reason: "This page is plain http on another host. The preview only loads https pages and pages on the \
                         gateway host's loopback; open it in your browser instead."
                    .into(),
            };
        }
        return web(url, None);
    }
    if host == "0.0.0.0" {
        let _ = url.set_host(Some("127.0.0.1"));
    }
    let port = url.port_or_known_default().unwrap_or(80);
    if port == 0 {
        return unsupported("Port 0 names no listening page.");
    }
    if gateway.is_ssh() {
        web(url, Some(port))
    } else if gateway.is_p2p() {
        if url.scheme() == "https" {
            return PreviewTarget::Unsupported {
                target: url.to_string(),
                reason: "HTTPS dev servers aren't supported over P2P yet.".into(),
            };
        }
        if crate::preview_ports::p2p_port_hard_denied(port) {
            return PreviewTarget::Unsupported {
                target: url.to_string(),
                reason: crate::preview_ports::p2p_port_refused_message(port),
            };
        }
        web(url, Some(port))
    } else if gateway_is_local(&gateway) {
        if gateway_endpoint_loopback_port(&gateway) == Some(port) {
            return unsupported("This port is the Hermes gateway's own API/dashboard and cannot be opened in Preview.");
        }
        web(url, None)
    } else {
        PreviewTarget::Unreachable {
            url: url.to_string(),
            reason: format!(
                "This page is on the gateway host's own loopback (port {port}), which this Mac cannot reach over the \
                 gateway's connection. Gateways connected over SSH forward such pages automatically; for a gateway \
                 that runs on this Mac, turn on \"Runs on this Mac\" in its settings."
            ),
        }
    }
}

fn web(url: Url, forward_port: Option<u16>) -> PreviewTarget {
    PreviewTarget::Web { origin: url.origin().ascii_serialization(), url: url.to_string(), forward_port }
}

fn file_target(path: &str, original: &str) -> PreviewTarget {
    match normalize_host_path(path) {
        Ok(path) => PreviewTarget::File { path },
        Err(e) => PreviewTarget::Unsupported { target: original.to_owned(), reason: e.to_string() },
    }
}

trait LossyFilePath {
    fn to_file_path_lossy(&self) -> Option<String>;
}

impl LossyFilePath for Url {
    /// The path of a `file:` URL as the gateway host spells it (percent-decoded once).
    fn to_file_path_lossy(&self) -> Option<String> {
        if self.scheme() != "file" {
            return None;
        }
        let decoded = url::form_urlencoded::parse(format!("p={}", self.path().replace('+', "%2B")).as_bytes()).next()?.1.into_owned();
        Some(decoded)
    }
}

/// How a file-backed preview tab's private origin is represented on the platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PreviewOriginMode {
    /// Desktop and iOS (`WKURLSchemeHandler`): `angelos-preview://<token>/<relative-path>`.
    CustomScheme,
    /// Android (`WebViewClient.shouldInterceptRequest`): `https://<token>.angelos-preview.invalid/<relative-path>`.
    SyntheticHttps,
}

/// Whether `host` sits inside the reserved `*.angelos-preview.invalid` synthetic preview namespace.
pub fn is_synthetic_preview_host(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    lower == PREVIEW_SYNTHETIC_HOST_APEX || lower.ends_with(PREVIEW_SYNTHETIC_HOST_SUFFIX)
}

/// Whether `url` targets the reserved `*.angelos-preview.invalid` synthetic preview namespace.
/// Android's `shouldInterceptRequest` answers every matching request natively (never returning `null`).
#[uniffi::export]
pub fn is_preview_synthetic_url(url: String) -> bool {
    Url::parse(&url).ok().and_then(|u| u.host_str().map(is_synthetic_preview_host)).unwrap_or(false)
}

/// Whether `token` is a valid opaque tab authority for both `angelos-preview://<token>` and
/// DNS label `<token>.angelos-preview.invalid` (1..=63 chars, lowercase ASCII alnum/`-`, no leading/trailing `-`).
pub fn is_valid_preview_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 63
        && !token.starts_with('-')
        && !token.ends_with('-')
        && token.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Canonical origin string for a file-preview tab in `mode`.
#[uniffi::export]
pub fn preview_file_origin(token: String, mode: PreviewOriginMode) -> Option<String> {
    if !is_valid_preview_token(&token) {
        return None;
    }
    Some(match mode {
        PreviewOriginMode::CustomScheme => format!("{PREVIEW_SCHEME}://{token}"),
        PreviewOriginMode::SyntheticHttps => format!("https://{token}{PREVIEW_SYNTHETIC_HOST_SUFFIX}"),
    })
}

/// Canonical origin string (`angelos-preview://<token>`) for a file-preview tab.
pub fn preview_scheme_origin(token: &str) -> Option<String> {
    preview_file_origin(token.to_owned(), PreviewOriginMode::CustomScheme)
}

fn file_origin_of(origin: &str) -> Option<(PreviewOriginMode, &str)> {
    if let Some(rest) = origin.strip_prefix("angelos-preview://") {
        return is_valid_preview_token(rest).then_some((PreviewOriginMode::CustomScheme, rest));
    }
    if let Some(token) = origin
        .strip_prefix("https://")
        .and_then(|rest| rest.strip_suffix(PREVIEW_SYNTHETIC_HOST_SUFFIX))
    {
        return is_valid_preview_token(token).then_some((PreviewOriginMode::SyntheticHttps, token));
    }
    None
}

fn percent_encode_segment(segment: &str) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(segment.as_bytes()).collect();
    encoded.replace('+', "%20")
}

fn percent_decode(segment: &str, strict: bool) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = (i + 2 < bytes.len())
                .then(|| (bytes[i + 1] as char).to_digit(16).zip((bytes[i + 2] as char).to_digit(16)))
                .flatten();
            if let Some((hi, lo)) = hex {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
            if strict { return None; }
        }
        out.push(bytes[i]);
        i += 1;
    }
    if strict { String::from_utf8(out).ok() } else { Some(String::from_utf8_lossy(&out).into_owned()) }
}

/// Strict single-pass percent-decoding: rejects truncated/non-hex `%` escapes and invalid UTF-8.
pub fn percent_decode_strict(segment: &str) -> Option<String> {
    percent_decode(segment, true)
}

fn is_unsafe_raw_segment(segment: &str) -> bool {
    segment.is_empty()
        || segment == "."
        || segment == ".."
        || segment.bytes().any(|b| b < 0x20 || b == 0x7f || b == b'/' || b == b'\\')
}

/// Validates and decodes one URL path segment for `angelos-preview://`. Rejects `.`, `..`, empty
/// segments, separators, backslashes, NUL/control characters, and multi-encoded traversal tricks
/// while still permitting filenames containing literal `%` (e.g. `50%_report.html` encoded as `50%25_report.html`).
fn decode_safe_scheme_segment(segment: &str) -> Option<String> {
    if is_unsafe_raw_segment(segment) { return None; }
    let decoded_once = percent_decode_strict(segment)?;
    let mut current = decoded_once.clone();
    for _ in 0..4 {
        if is_unsafe_raw_segment(&current) { return None; }
        let next = percent_decode(&current, false)?;
        if next == current { return Some(decoded_once); }
        current = next;
    }
    None
}

/// Formats a file-preview URL for `mode` (`angelos-preview://<token>/<rel>` or
/// `https://<token>.angelos-preview.invalid/<rel>`), validating that `relative_path` contains
/// only safe relative segments and percent-encoding literal characters including `%` and spaces.
pub fn preview_file_url(token: &str, mode: PreviewOriginMode, relative_path: &str) -> Option<String> {
    let origin = preview_file_origin(token.to_owned(), mode)?;
    let trimmed = relative_path.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        return None;
    }
    let mut encoded = Vec::new();
    for segment in trimmed.split('/') {
        if is_unsafe_raw_segment(segment) {
            return None;
        }
        let enc = percent_encode_segment(segment);
        if decode_safe_scheme_segment(&enc).as_deref() != Some(segment) {
            return None;
        }
        encoded.push(enc);
    }
    if encoded.is_empty() {
        return None;
    }
    Some(format!("{origin}/{}", encoded.join("/")))
}

/// Formats `angelos-preview://<token>/<relative_path>`.
pub fn preview_scheme_url(token: &str, relative_path: &str) -> Option<String> {
    preview_file_url(token, PreviewOriginMode::CustomScheme, relative_path)
}

/// Parses and validates a file-preview URL in `mode`, stripping any `?query` or `#fragment` and
/// returning the safe decoded relative path. Rejects mismatched/uppercase tokens, ports/userinfo,
/// subdomains/spoofed hosts, `..`, `%2e%2e`, `%252e%252e`, `%2f`, `%5c`, backslashes, and control bytes.
pub fn preview_file_relative_path(expected_token: &str, mode: PreviewOriginMode, url: &str) -> Option<String> {
    if !is_valid_preview_token(expected_token) {
        return None;
    }
    let before_fragment = url.split('#').next()?;
    let before_query = before_fragment.split('?').next()?;
    if before_query.bytes().any(|b| b < 0x20 || b == 0x7f || b == b'\\') {
        return None;
    }
    let (scheme, rest) = before_query.split_once("://")?;
    let (expected_scheme, expected_authority) = match mode {
        PreviewOriginMode::CustomScheme => (PREVIEW_SCHEME, expected_token.to_owned()),
        PreviewOriginMode::SyntheticHttps => ("https", format!("{expected_token}{PREVIEW_SYNTHETIC_HOST_SUFFIX}")),
    };
    if !scheme.eq_ignore_ascii_case(expected_scheme) {
        return None;
    }
    let (authority, raw_path) = rest.split_once('/')?;
    if authority != expected_authority || raw_path.is_empty() {
        return None;
    }
    let parsed = Url::parse(url).ok()?;
    if !parsed.scheme().eq_ignore_ascii_case(expected_scheme)
        || parsed.host_str() != Some(expected_authority.as_str())
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    let mut segments = Vec::new();
    for segment in raw_path.split('/') {
        segments.push(decode_safe_scheme_segment(segment)?);
    }
    if segments.is_empty() {
        return None;
    }
    Some(segments.join("/"))
}

/// Parses and validates an `angelos-preview://<expected_token>/<relative_path>` URL.
pub fn preview_scheme_relative_path(expected_token: &str, url: &str) -> Option<String> {
    preview_file_relative_path(expected_token, PreviewOriginMode::CustomScheme, url)
}

/// Exported relative-path extractor for both custom-scheme and synthetic-HTTPS file-preview URLs.
#[uniffi::export]
pub fn preview_file_request_relative_path(token: String, mode: PreviewOriginMode, url: String) -> Option<String> {
    preview_file_relative_path(&token, mode, &url)
}

/// Maps a file-preview request URL in `mode` to a confined gateway host path.
pub fn resolve_preview_file_url_path(
    expected_token: &str,
    mode: PreviewOriginMode,
    url: &str,
    root: &str,
    exact_file: Option<&str>,
) -> Option<String> {
    let rel = preview_file_relative_path(expected_token, mode, url)?;
    if let Some(exact) = exact_file {
        let normalized = normalize_host_path(exact).ok()?;
        let basename = normalized.rsplit('/').next().filter(|name| !name.is_empty())?;
        return (rel == basename).then_some(normalized);
    }
    let root = normalize_host_path(root).ok()?;
    let candidate = format!("{}/{rel}", root.trim_end_matches('/'));
    confine(&root, &candidate).ok()
}

/// Maps an `angelos-preview://` request URL to a confined gateway host path.
/// - When `exact_file` is `Some(path)` (exact-file-only mode), only the single opened file's
///   basename URL is permitted; all sibling or subdirectory requests return `None`.
/// - When `exact_file` is `None` (project-root mode), the relative path is joined onto `root` and
///   checked with `core::workspace::confine`.
pub fn resolve_preview_scheme_path(
    expected_token: &str,
    url: &str,
    root: &str,
    exact_file: Option<&str>,
) -> Option<String> {
    resolve_preview_file_url_path(expected_token, PreviewOriginMode::CustomScheme, url, root, exact_file)
}

/// Whether the preview may navigate to `url`: only inside the origin it was opened on (the
/// web view refuses everything else and offers to open it in the browser instead).
#[uniffi::export]
pub fn preview_navigation_allowed(origin: String, url: String) -> bool {
    if url == "about:blank" {
        return true;
    }
    if let Some((mode, token)) = file_origin_of(&origin) {
        return preview_file_relative_path(token, mode, &url).is_some();
    }
    Url::parse(&url).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && !u.host_str().is_some_and(is_synthetic_preview_host)
            && u.origin().ascii_serialization() == origin
    })
}

/// Whether a subframe (iframe) of the preview may load `url`: any web page (embeds, sign-in
/// widgets), `about:` and nothing else. Only the main frame is confined to the opened origin.
#[uniffi::export]
pub fn preview_subframe_allowed(url: String) -> bool {
    url.starts_with("about:")
        || Url::parse(&url).is_ok_and(|u| {
            matches!(u.scheme(), "http" | "https") && !u.host_str().is_some_and(is_synthetic_preview_host)
        })
}

/// Policy decision for a `WebView` navigation request inside the preview pane.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PreviewNavigationDecision {
    /// Load the request inside the preview `WebView`.
    Allow,
    /// Refuse the navigation inside the `WebView`.
    Block,
    /// Cancel in-WebView navigation and open `url` in the system browser instead.
    OpenInBrowser { url: String },
}

/// Whether `url` targets a loopback address on a port (or origin) other than `origin`'s own loopback port.
/// When `origin` is not a loopback origin at all, any loopback target is considered off-origin loopback.
fn is_other_loopback_port(origin: &str, url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if !is_loopback_host(host) {
        return false;
    }
    let Some(origin_url) = Url::parse(origin).ok() else {
        return true;
    };
    let Some(origin_host) = origin_url.host_str() else {
        return true;
    };
    if !is_loopback_host(origin_host) {
        return true;
    }
    url.origin().ascii_serialization() != origin
        || url.port_or_known_default() != origin_url.port_or_known_default()
}

/// Decide how the preview `WebView` should handle a navigation to `url` when the tab was opened
/// on `origin`:
/// - Main-frame navigation stays on `origin` (`preview_navigation_allowed`).
/// - A link the user taps (`is_user_gesture == true`) on the main frame that leaves `origin` opens
///   in the system browser instead of in the `WebView`, except requests to another loopback port,
///   which are refused (N4).
/// - Subframes may load web pages (`http`, `https`, `about:`), except requests to loopback ports
///   other than the page's own origin's port, which are refused (N4).
#[uniffi::export]
pub fn preview_navigation_decision(
    origin: String,
    url: String,
    is_main_frame: bool,
    is_user_gesture: bool,
) -> PreviewNavigationDecision {
    if let Some((mode, token)) = file_origin_of(&origin) {
        if !is_main_frame {
            // File previews enforce `frame-src 'none'`: block all subframe navigations.
            return PreviewNavigationDecision::Block;
        }
        if url == "about:blank" {
            return PreviewNavigationDecision::Allow;
        }
        if preview_file_relative_path(token, mode, &url).is_some() {
            return PreviewNavigationDecision::Allow;
        }
        let Ok(parsed) = Url::parse(&url) else {
            return PreviewNavigationDecision::Block;
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            return PreviewNavigationDecision::Block;
        }
        if parsed.host_str().is_some_and(|h| is_loopback_host(h) || is_synthetic_preview_host(h)) {
            return PreviewNavigationDecision::Block;
        }
        return if is_user_gesture {
            PreviewNavigationDecision::OpenInBrowser { url }
        } else {
            PreviewNavigationDecision::Block
        };
    }
    if url == "about:blank" {
        return PreviewNavigationDecision::Allow;
    }
    if !is_main_frame && url.starts_with("about:") {
        return PreviewNavigationDecision::Allow;
    }
    let Ok(parsed) = Url::parse(&url) else {
        return PreviewNavigationDecision::Block;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return PreviewNavigationDecision::Block;
    }
    if parsed.host_str().is_some_and(is_synthetic_preview_host) {
        return PreviewNavigationDecision::Block;
    }
    if is_other_loopback_port(&origin, &parsed) {
        return PreviewNavigationDecision::Block;
    }
    if is_main_frame {
        if preview_navigation_allowed(origin, url.clone()) {
            PreviewNavigationDecision::Allow
        } else if is_user_gesture {
            PreviewNavigationDecision::OpenInBrowser { url }
        } else {
            PreviewNavigationDecision::Block
        }
    } else if preview_subframe_allowed(url) {
        PreviewNavigationDecision::Allow
    } else {
        PreviewNavigationDecision::Block
    }
}

/// Whether the preview `WebView` may fetch `url` (main frame, subframe, or subresource via
/// `shouldInterceptRequest`):
/// - Only `about:` and `http`/`https` are permitted (no `file:`, `content:`, `javascript:`, etc.).
/// - Requests to loopback ports other than the page's own origin's port are refused.
/// - Cross-tab private file preview origins (`angelos-preview://` and `*.angelos-preview.invalid`)
///   are refused everywhere.
/// - Main-frame requests must remain on `origin`.
#[uniffi::export]
pub fn preview_request_allowed(origin: String, url: String, is_main_frame: bool) -> bool {
    // For file-preview tabs (`angelos-preview://<token>` or `https://<token>.angelos-preview.invalid`):
    // same-token paths are allowed; non-loopback, non-synthetic `https:` subresources are allowed
    // (matching `PREVIEW_FILE_CSP`); `http:`, loopback, cross-tab preview origins, and non-web
    // schemes are refused.
    if let Some((mode, token)) = file_origin_of(&origin) {
        if is_main_frame && url == "about:blank" {
            return true;
        }
        if preview_file_relative_path(token, mode, &url).is_some() {
            return true;
        }
        if is_main_frame {
            return false;
        }
        let Ok(parsed) = Url::parse(&url) else {
            return false;
        };
        return parsed.scheme() == "https"
            && !parsed.host_str().is_some_and(|h| is_loopback_host(h) || is_synthetic_preview_host(h));
    }
    if url == "about:blank" || (!is_main_frame && url.starts_with("about:")) {
        return true;
    }
    let Ok(parsed) = Url::parse(&url) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    if parsed.host_str().is_some_and(is_synthetic_preview_host) {
        return false;
    }
    if is_other_loopback_port(&origin, &parsed) {
        return false;
    }
    if is_main_frame {
        preview_navigation_allowed(origin, url)
    } else {
        preview_subframe_allowed(url)
    }
}

/// How a file-backed preview tab's file handler confines requests (D4).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum PreviewRoot {
    /// Inside one of the chat's safe project folders: sibling assets inside `root` are served.
    Project { root: String, relative_path: String },
    /// Outside any safe project folder: ONLY this single file is served.
    ExactFile { path: String, filename: String },
}

impl PreviewRoot {
    pub fn confine_root(&self) -> &str {
        match self { Self::Project { root, .. } => root, Self::ExactFile { path, .. } => path }
    }
    pub fn entry_relative_path(&self) -> &str {
        match self { Self::Project { relative_path, .. } => relative_path, Self::ExactFile { filename, .. } => filename }
    }
    pub fn exact_file(&self) -> Option<&str> {
        match self { Self::Project { .. } => None, Self::ExactFile { path, .. } => Some(path) }
    }
    pub fn entry_url(&self, token: &str, mode: PreviewOriginMode) -> Option<String> {
        preview_file_url(token, mode, self.entry_relative_path())
    }
    pub fn resolve_request_url(&self, token: &str, mode: PreviewOriginMode, url: &str) -> Option<String> {
        resolve_preview_file_url_path(token, mode, url, self.confine_root(), self.exact_file())
    }
    pub fn entry_scheme_url(&self, token: &str) -> Option<String> {
        self.entry_url(token, PreviewOriginMode::CustomScheme)
    }
    pub fn resolve_scheme_url(&self, token: &str, url: &str) -> Option<String> {
        self.resolve_request_url(token, PreviewOriginMode::CustomScheme, url)
    }
}

/// Entry URL for a file-preview tab (`angelos-preview://<token>/...` or `https://<token>.angelos-preview.invalid/...`).
#[uniffi::export]
pub fn preview_file_entry_url(root: PreviewRoot, token: String, mode: PreviewOriginMode) -> Option<String> {
    root.entry_url(&token, mode)
}

/// Maps a file-preview request URL in `mode` to its confined gateway host path under `root`.
/// Rejects wrong tokens, cross-tab origins, traversal, and siblings in `ExactFile` mode.
#[uniffi::export]
pub fn preview_file_request_path(
    root: PreviewRoot,
    token: String,
    mode: PreviewOriginMode,
    url: String,
) -> Option<String> {
    root.resolve_request_url(&token, mode, &url)
}

/// Internal `&str` check for forbidden multi-file preview roots (`/`, Windows drive root, home
/// folders, `/tmp`, `.hermes`, or any profile home / parent thereof).
pub(crate) fn is_forbidden_root_path(path: &str, profile_homes: &[String]) -> bool {
    let Ok(norm) = normalize_host_path(path) else { return true };
    let b = norm.as_bytes();
    if norm == "/" || (b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/') {
        return true;
    }
    let lower = norm.to_ascii_lowercase();
    if matches!(lower.as_str(), "/root" | "/home" | "/users" | "/tmp" | "/private/tmp" | "/var/tmp") {
        return true;
    }
    let segs: Vec<&str> = norm.trim_start_matches('/').split('/').collect();
    if (segs.len() == 2 && matches!(segs[0].to_ascii_lowercase().as_str(), "users" | "home"))
        || segs.iter().any(|s| s.eq_ignore_ascii_case(".hermes"))
    {
        return true;
    }
    profile_homes.iter().filter_map(|h| normalize_host_path(h).ok()).any(|home| {
        let parent = home.rsplit_once('/').map(|(p, _)| if p.is_empty() { "/" } else { p });
        norm == home || norm.starts_with(&format!("{home}/")) || parent == Some(norm.as_str())
    })
}

/// Returns `true` if `path` must NEVER be used as a multi-file preview root.
#[uniffi::export]
pub fn is_forbidden_project_root(path: String, profile_homes: Vec<String>) -> bool {
    is_forbidden_root_path(&path, &profile_homes)
}

/// Chooses the confinement root for `file_path` (D4): most specific safe project folder
/// containing `file_path`, or `PreviewRoot::ExactFile` otherwise. Never falls back to `chat.cwd`.
pub fn choose_file_root(file_path: &str, project_folders: &[String], profile_homes: &[String]) -> Option<PreviewRoot> {
    let norm_file = normalize_host_path(file_path).ok()?;
    let filename = norm_file.rsplit('/').next().filter(|s| !s.is_empty())?.to_owned();
    let best = project_folders
        .iter()
        .filter(|folder| !is_forbidden_root_path(folder, profile_homes))
        .filter_map(|folder| normalize_host_path(folder).ok())
        .filter_map(|root| workspace_relative_path(root.clone(), norm_file.clone()).filter(|r| !r.is_empty()).map(|rel| (root, rel)))
        .max_by_key(|(root, _)| root.len());
    Some(match best {
        Some((root, relative_path)) => PreviewRoot::Project { root, relative_path },
        None => PreviewRoot::ExactFile { path: norm_file, filename },
    })
}

/// Exported confinement root selector for mobile/desktop file previews.
#[uniffi::export]
pub fn choose_preview_file_root(
    file_path: String,
    project_folders: Vec<String>,
    profile_homes: Vec<String>,
) -> Option<PreviewRoot> {
    choose_file_root(&file_path, &project_folders, &profile_homes)
}

/// Selects candidate project folders for a session from its gateway/profile's project tree and
/// stored projects, skipping archived projects and forbidden roots in the `owns_cwd` fallback.
#[uniffi::export]
pub fn select_preview_project_folders(
    nodes: Vec<ProjectNode>,
    stored: Vec<ProjectInfo>,
    session_id: String,
    cwd: Option<String>,
    profile_homes: Vec<String>,
) -> Vec<String> {
    fn push_unique(folders: &mut Vec<String>, path: &str) {
        let trimmed = path.trim();
        if !trimmed.is_empty() && !folders.iter().any(|existing| existing == trimmed) {
            folders.push(trimmed.to_owned());
        }
    }
    fn push_project(folders: &mut Vec<String>, project: &ProjectInfo) {
        for p in project.primary_path.as_deref().into_iter().chain(project.folders.iter().map(String::as_str)) {
            push_unique(folders, p);
        }
    }
    let mut folders = Vec::new();
    let mut matched_project = false;
    for node in nodes.iter().filter(|n| !n.is_no_project && n.session_ids.iter().any(|id| id == &session_id)) {
        matched_project = true;
        if let Some(path) = &node.path {
            push_unique(&mut folders, path);
        }
        if let Some(project) = stored.iter().find(|p| p.id == node.id && !p.archived) {
            push_project(&mut folders, project);
        }
    }
    if !matched_project {
        if let Some(cwd) = cwd.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            for project in stored.iter().filter(|p| !p.archived) {
                let owns_cwd = project
                    .primary_path
                    .as_deref()
                    .into_iter()
                    .chain(project.folders.iter().map(String::as_str))
                    .filter(|root| !is_forbidden_root_path(root, &profile_homes))
                    .any(|root| workspace_contains(root.to_owned(), cwd.to_owned()));
                if owns_cwd {
                    push_project(&mut folders, project);
                }
            }
        }
    }
    folders
}

/// How a gateway file should be presented inside Preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum FilePreviewKind {
    /// HTML / SVG: defaults to Preview, Source toggle enabled.
    WebDocument,
    /// Images / PDF: defaults to Preview, no Source toggle (binary).
    BinaryRenderable,
    /// Plain text / code: defaults to Source (no WebView needed).
    SourceOnly,
    /// Native Markdown with a Raw source toggle.
    Markdown,
}

/// Lowercased file extension (up to 10 chars) stripped of `?query`/`#fragment`.
pub fn preview_file_extension(path: &str) -> Option<String> {
    let bare = path.split(['?', '#']).next().unwrap_or(path);
    let name = bare.rsplit(['/', '\\']).next().unwrap_or(bare);
    let (_, ext) = name.rsplit_once('.')?;
    (!ext.is_empty() && ext.len() <= 10).then(|| ext.to_ascii_lowercase())
}

/// Classifies a gateway file path for Preview.
#[uniffi::export]
pub fn classify_file_preview(path: String) -> FilePreviewKind {
    match preview_file_extension(&path).as_deref() {
        Some("md" | "markdown" | "mdown") => FilePreviewKind::Markdown,
        Some("html" | "htm" | "xhtml" | "svg") => FilePreviewKind::WebDocument,
        Some("pdf" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico") => {
            FilePreviewKind::BinaryRenderable
        }
        _ => FilePreviewKind::SourceOnly,
    }
}

/// Content-Type breakdown for file-preview responses across Android (`mime_type` + `encoding`)
/// and desktop/iOS (`header_value`).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PreviewContentType {
    /// Bare MIME type without parameters (e.g. `"text/html"`, `"image/png"`).
    pub mime_type: String,
    /// Character encoding (`Some("utf-8")` for text/SVG/JS/JSON/XML, `None` for binary).
    pub encoding: Option<String>,
    /// Full HTTP `Content-Type` header value (e.g. `"text/html; charset=utf-8"`).
    pub header_value: String,
}

/// Resolves MIME type, optional UTF-8 encoding, and full `Content-Type` header for a file-preview
/// response, falling back to extension-based MIME when the gateway reports `application/octet-stream`.
#[uniffi::export]
pub fn preview_content_type(path: String, gateway_mime: String) -> PreviewContentType {
    let base = gateway_mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let mime = if !base.is_empty() && base != "application/octet-stream" {
        base
    } else {
        match preview_file_extension(&path).as_deref() {
            Some("html" | "htm") => "text/html",
            Some("xhtml") => "application/xhtml+xml",
            Some("css") => "text/css",
            Some("js" | "mjs" | "cjs") => "text/javascript",
            Some("svg") => "image/svg+xml",
            Some("json") => "application/json",
            Some("xml") => "application/xml",
            Some("pdf") => "application/pdf",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            Some("bmp") => "image/bmp",
            Some("ico") => "image/x-icon",
            Some("woff2") => "font/woff2",
            Some("woff") => "font/woff",
            Some("ttf") => "font/ttf",
            Some("otf") => "font/otf",
            Some("txt" | "md" | "csv") => "text/plain",
            _ => "application/octet-stream",
        }
        .to_owned()
    };
    let is_utf8_text = mime.starts_with("text/")
        || matches!(
            mime.as_str(),
            "image/svg+xml"
                | "application/javascript"
                | "application/json"
                | "application/xml"
                | "application/xhtml+xml"
        );
    let encoding = is_utf8_text.then(|| "utf-8".to_owned());
    let header_value = if is_utf8_text { format!("{mime}; charset=utf-8") } else { mime.clone() };
    PreviewContentType { mime_type: mime, encoding, header_value }
}

/// Outcome of comparing a new `/api/fs/stat` stamp against the tab's loaded baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum PreviewStatDecision {
    /// First stamp captured for this load: store it and proceed with initial load.
    BaselineSet,
    /// Stamp matches the loaded document: no reload needed.
    Unchanged,
    /// Stamp changed (or recovered after a missed baseline): trigger reload.
    Changed,
}

/// Decides whether a successful `/api/fs/stat` response sets the baseline, is unchanged, or
/// requires reloading the previewed file.
#[uniffi::export]
pub fn preview_stat_decision(
    previous_stamp: Option<String>,
    missed_baseline: bool,
    current_stamp: String,
) -> PreviewStatDecision {
    if missed_baseline {
        return PreviewStatDecision::Changed;
    }
    match previous_stamp {
        None => PreviewStatDecision::BaselineSet,
        Some(prev) if prev == current_stamp => PreviewStatDecision::Unchanged,
        Some(_) => PreviewStatDecision::Changed,
    }
}

/// `url` moved to `127.0.0.1:<local_port>` (the local end of an SSH or P2P forward of its port),
/// path and query kept.
#[uniffi::export]
pub fn preview_forwarded_url(url: String, local_port: u16) -> Option<String> {
    let mut url = Url::parse(&url).ok()?;
    url.set_host(Some("127.0.0.1")).ok()?;
    url.set_port(Some(local_port)).ok()?;
    Some(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gw(mode: &str, endpoint: &str) -> GatewayConfig {
        GatewayConfig {
            id: "g".into(),
            name: "G".into(),
            endpoint: endpoint.into(),
            auth_token: None,
            operator_name: "Ana".into(),
            is_active: true,
            mode: mode.into(),
            ssh_host: Some("box".into()),
            ssh_user: None,
            ssh_port: None,
            ssh_key_path: None,
            ssh_key_id: None,
            ssh_remote_port: None,
            credential_kind: "session_token".into(),
            runs_on_this_mac: false,
            has_auth_token: false,
            token_unreadable_reason: None,
            pinned_ca_pem: None,
            p2p_server_key: None,
            p2p_bootstrap: None,
            p2p_device_key_id: None,
            p2p_device_public_key: None,
            p2p_label: None,
            p2p_pending: false,
            p2p_invite_id: None,
            paused: false,
            auth_username: None,
        }
    }

    fn resolve(raw: &str, gateway: &GatewayConfig) -> PreviewTarget {
        resolve_preview_target(raw.into(), Some("/srv/app".into()), gateway.clone())
    }

    #[test]
    fn loopback_pages_are_forwarded_over_ssh_and_refused_on_a_remote_gateway() {
        let ssh = gw("ssh", "ws://127.0.0.1:0/api/ws");
        let p2p = gw("p2p", "");
        let remote = gw("remote", "wss://gw.example/api/ws");
        let local = GatewayConfig { runs_on_this_mac: true, ..gw("remote", "ws://127.0.0.1:8642/api/ws") };
        assert_eq!(resolve("http://localhost:5173/app?x=1", &ssh), PreviewTarget::Web {
            url: "http://localhost:5173/app?x=1".into(), origin: "http://localhost:5173".into(), forward_port: Some(5173) });
        assert_eq!(resolve("http://localhost:5173/app?x=1", &p2p), PreviewTarget::Web {
            url: "http://localhost:5173/app?x=1".into(), origin: "http://localhost:5173".into(), forward_port: Some(5173) });
        assert_eq!(resolve("127.0.0.1:3000/home", &p2p), PreviewTarget::Web {
            url: "http://127.0.0.1:3000/home".into(), origin: "http://127.0.0.1:3000".into(), forward_port: Some(3000) });
        assert_eq!(resolve("[::1]:8080/vite", &p2p), PreviewTarget::Web {
            url: "http://[::1]:8080/vite".into(), origin: "http://[::1]:8080".into(), forward_port: Some(8080) });
        assert_eq!(resolve("http://[::1]:5173/", &p2p), PreviewTarget::Web {
            url: "http://[::1]:5173/".into(), origin: "http://[::1]:5173".into(), forward_port: Some(5173) });
        assert_eq!(resolve("https://localhost:5173/app", &p2p), PreviewTarget::Unsupported {
            target: "https://localhost:5173/app".into(),
            reason: "HTTPS dev servers aren't supported over P2P yet.".into(),
        });
        assert!(matches!(resolve("https://[::1]:5173/", &p2p), PreviewTarget::Unsupported { target, reason }
            if target == "https://[::1]:5173/" && reason.contains("HTTPS dev servers aren't supported over P2P yet")));
        assert!(matches!(resolve("http://localhost:5432/", &p2p), PreviewTarget::Unsupported { target, reason }
            if target == "http://localhost:5432/" && reason.contains("hermes-p2p never forwards this port")));
        assert!(matches!(resolve("http://127.0.0.1:80/", &p2p), PreviewTarget::Unsupported { target, reason }
            if target == "http://127.0.0.1/" && reason.contains("hermes-p2p never forwards this port")));
        assert!(matches!(resolve("localhost:3000", &remote), PreviewTarget::Unreachable { url, .. } if url == "http://localhost:3000/"));
        assert!(matches!(resolve("http://0.0.0.0:8000/", &local), PreviewTarget::Web { url, forward_port: None, .. } if url == "http://127.0.0.1:8000/"));
        assert_eq!(preview_forwarded_url("http://localhost:5173/app?x=1".into(), 61234).as_deref(), Some("http://127.0.0.1:61234/app?x=1"));
        assert_eq!(preview_forwarded_url("http://[::1]:5173/app?x=1".into(), 61234).as_deref(), Some("http://127.0.0.1:61234/app?x=1"));
    }

    /// P2-8: a loopback endpoint is not proof the gateway runs on this Mac (an `ssh -L` or a VM
    /// forward looks the same); only the user's "Runs on this Mac" setting is.
    #[test]
    fn a_loopback_endpoint_alone_is_not_this_mac() {
        let forwarded = gw("remote", "ws://127.0.0.1:8642/api/ws");
        assert!(matches!(resolve("http://localhost:5173/", &forwarded), PreviewTarget::Unreachable { .. }));
        let mut ssh_flagged = gw("ssh", "ws://127.0.0.1:0/api/ws");
        ssh_flagged.runs_on_this_mac = true;
        assert!(matches!(resolve("http://localhost:5173/", &ssh_flagged), PreviewTarget::Web { forward_port: Some(5173), .. }), "SSH still forwards");
    }

    /// P2-7 / P2-11: plain http off the loopback goes to the browser; port 0 is no page.
    #[test]
    fn plain_http_elsewhere_opens_in_the_browser_and_port_zero_is_refused() {
        let remote = gw("remote", "wss://gw.example/api/ws");
        let ssh = gw("ssh", "ws://127.0.0.1:0/api/ws");
        assert!(matches!(resolve("http://intranet.example/x", &remote), PreviewTarget::External { url, .. } if url == "http://intranet.example/x"));
        assert!(matches!(resolve("http://10.0.0.5:8080/", &ssh), PreviewTarget::External { .. }));
        assert!(matches!(resolve("https://intranet.example/x", &remote), PreviewTarget::Web { .. }));
        assert!(matches!(resolve("http://localhost:0/", &ssh), PreviewTarget::Unsupported { .. }));
    }

    /// P2-9: subframes are not confined to the page's origin (embeds), only to web schemes.
    #[test]
    fn subframes_may_load_any_web_page_but_no_other_scheme() {
        assert!(preview_subframe_allowed("https://www.youtube.com/embed/x".into()));
        assert!(preview_subframe_allowed("about:blank".into()));
        assert!(!preview_subframe_allowed("file:///etc/passwd".into()));
        assert!(!preview_subframe_allowed("javascript:alert(1)".into()));
    }

    #[test]
    fn public_pages_load_directly_and_hosts_get_a_scheme() {
        let remote = gw("remote", "wss://gw.example/api/ws");
        assert!(matches!(resolve("example.com/docs", &remote), PreviewTarget::Web { url, origin, forward_port: None }
            if url == "https://example.com/docs" && origin == "https://example.com"));
        for bad in ["javascript:alert(1)", "data:text/html,x", "ftp://h/x", "about:blank"] {
            assert!(matches!(resolve(bad, &remote), PreviewTarget::Unsupported { .. }), "{bad}");
        }
    }

    #[test]
    fn paths_become_gateway_files_and_never_climb() {
        let remote = gw("remote", "wss://gw.example/api/ws");
        assert_eq!(resolve("/srv/app/index.html", &remote), PreviewTarget::File { path: "/srv/app/index.html".into() });
        assert_eq!(resolve("file:///srv/app/a%20b.html", &remote), PreviewTarget::File { path: "/srv/app/a b.html".into() });
        assert_eq!(resolve("./dist/index.html", &remote), PreviewTarget::File { path: "/srv/app/dist/index.html".into() });
        assert!(matches!(resolve("../etc/passwd", &remote), PreviewTarget::Unsupported { .. }));
        assert!(matches!(resolve_preview_target("dist/a.html".into(), None, remote), PreviewTarget::Unsupported { .. }));
    }

    #[test]
    fn navigation_stays_on_the_opened_origin() {
        assert!(preview_navigation_allowed("http://127.0.0.1:61234".into(), "http://127.0.0.1:61234/next".into()));
        assert!(!preview_navigation_allowed("http://127.0.0.1:61234".into(), "http://127.0.0.1:61235/".into()));
        assert!(!preview_navigation_allowed("https://example.com".into(), "https://evil.example/".into()));
        assert!(!preview_navigation_allowed("https://example.com".into(), "javascript:alert(1)".into()));
        assert!(preview_navigation_allowed("https://example.com".into(), "about:blank".into()));
    }

    #[test]
    fn navigation_decision_hands_off_tapped_external_links_and_blocks_other_loopback_ports() {
        let origin = "http://127.0.0.1:61234";
        // Same-origin main-frame navigation stays in WebView.
        assert_eq!(
            preview_navigation_decision(origin.into(), "http://127.0.0.1:61234/docs".into(), true, false),
            PreviewNavigationDecision::Allow
        );
        // User tap leaving the origin opens in the system browser.
        assert_eq!(
            preview_navigation_decision(origin.into(), "https://example.com/out".into(), true, true),
            PreviewNavigationDecision::OpenInBrowser { url: "https://example.com/out".into() }
        );
        // Non-gesture main-frame navigation leaving the origin is blocked.
        assert_eq!(
            preview_navigation_decision(origin.into(), "https://example.com/out".into(), true, false),
            PreviewNavigationDecision::Block
        );
        // Requests to other loopback ports are refused even on user gesture or inside subframes/subresources.
        for bad_loopback in [
            "http://127.0.0.1:61235/",
            "http://127.0.0.1:8080/api",
            "http://localhost:61234/",
            "http://localhost:3000/",
            "http://[::1]:61234/",
            "http://0.0.0.0:61234/",
        ] {
            assert_eq!(
                preview_navigation_decision(origin.into(), bad_loopback.into(), true, true),
                PreviewNavigationDecision::Block,
                "main frame gesture {bad_loopback}"
            );
            assert_eq!(
                preview_navigation_decision(origin.into(), bad_loopback.into(), false, false),
                PreviewNavigationDecision::Block,
                "subframe {bad_loopback}"
            );
            assert!(
                !preview_request_allowed(origin.into(), bad_loopback.into(), false),
                "subresource {bad_loopback}"
            );
        }
        // Same loopback origin is allowed for subframes and subresources.
        assert_eq!(
            preview_navigation_decision(origin.into(), "http://127.0.0.1:61234/embed".into(), false, false),
            PreviewNavigationDecision::Allow
        );
        assert!(preview_request_allowed(origin.into(), "http://127.0.0.1:61234/app.js".into(), false));
        // Web subframes/subresources on non-loopback hosts are allowed.
        assert_eq!(
            preview_navigation_decision(origin.into(), "https://www.youtube.com/embed/x".into(), false, false),
            PreviewNavigationDecision::Allow
        );
        assert!(preview_request_allowed(origin.into(), "https://cdn.example.com/app.js".into(), false));
        // Non-web schemes (file:, content:, javascript:) are refused everywhere.
        for non_web in ["file:///etc/passwd", "content://media/external/file/1", "javascript:alert(1)"] {
            assert_eq!(
                preview_navigation_decision(origin.into(), non_web.into(), false, true),
                PreviewNavigationDecision::Block,
                "{non_web}"
            );
            assert!(!preview_request_allowed(origin.into(), non_web.into(), false), "{non_web}");
        }
        // Web tabs must never reach the private file preview scheme.
        let scheme_url = "angelos-preview://tab0123456789abcdef/index.html";
        assert_eq!(
            preview_navigation_decision(origin.into(), scheme_url.into(), true, true),
            PreviewNavigationDecision::Block
        );
        assert!(!preview_request_allowed(origin.into(), scheme_url.into(), false));
    }

    #[test]
    fn file_preview_csp_matches_exact_approved_header() {
        assert_eq!(
            preview_file_csp(),
            "default-src 'self' data: blob:; \
             script-src 'self' https: data: blob: 'unsafe-inline'; \
             style-src 'self' https: data: blob: 'unsafe-inline'; \
             img-src 'self' https: data: blob:; \
             font-src 'self' https: data: blob:; \
             media-src 'self' data: blob:; \
             connect-src 'self'; \
             frame-src 'none'; \
             object-src 'none'; \
             form-action 'none'; \
             base-uri 'self'"
        );
    }

    #[test]
    fn scheme_url_formats_parses_and_rejects_traversal_and_wrong_tokens() {
        let tok = "a1b2c3d4e5f60718";
        let url = preview_scheme_url(tok, "pages/index-v7.19.html").expect("valid scheme url");
        assert_eq!(url, format!("angelos-preview://{tok}/pages/index-v7.19.html"));
        assert_eq!(
            preview_scheme_relative_path(tok, &format!("{url}?v=2#top")).as_deref(),
            Some("pages/index-v7.19.html")
        );

        let spaced = preview_scheme_url(tok, "my dir/report v1.html").expect("spaced url");
        assert_eq!(spaced, format!("angelos-preview://{tok}/my%20dir/report%20v1.html"));
        assert_eq!(
            preview_scheme_relative_path(tok, &spaced).as_deref(),
            Some("my dir/report v1.html")
        );

        // Wrong token, ports, userinfo, and traversal/encoding attacks must all be rejected.
        for bad in [
            format!("angelos-preview://other000000000000/index.html"),
            format!("angelos-preview://{tok}:8080/index.html"),
            format!("angelos-preview://user@{tok}/index.html"),
            format!("angelos-preview://{tok}/"),
            format!("angelos-preview://{tok}/../etc/passwd"),
            format!("angelos-preview://{tok}/a/../../etc/passwd"),
            format!("angelos-preview://{tok}/%2e%2e/etc/passwd"),
            format!("angelos-preview://{tok}/%252e%252e/etc/passwd"),
            format!("angelos-preview://{tok}/a%2fb.html"),
            format!("angelos-preview://{tok}/a%5cb.html"),
            format!("angelos-preview://{tok}/a\\b.html"),
            format!("angelos-preview://{tok}/a%00b.html"),
            format!("angelos-preview://{tok}//index.html"),
            format!("angelos-preview://{tok}/dir/"),
            "file:///srv/app/index.html".into(),
            "https://example.com/index.html".into(),
        ] {
            assert_eq!(preview_scheme_relative_path(tok, &bad), None, "expected reject for {bad}");
        }
        assert_eq!(preview_scheme_url("BAD_TOKEN", "index.html"), None);
        assert_eq!(preview_scheme_url(tok, "/abs/index.html"), None);
        assert_eq!(preview_scheme_url(tok, "../index.html"), None);

        // Regression (claude m5 / agy m11): filenames containing literal `%` must encode and parse cleanly.
        for name in ["50%.html", "50%_report.html", "sub/100% done.html", "report%20v1.html"] {
            let url = preview_scheme_url(tok, name).unwrap_or_else(|| panic!("expected valid scheme url for {name}"));
            assert_eq!(preview_scheme_relative_path(tok, &url).as_deref(), Some(name), "round-trip {name}");
        }
        // Double-encoded traversal & separator attacks must still be rejected.
        for attack in [
            format!("angelos-preview://{tok}/%252e%252e/etc/passwd"),
            format!("angelos-preview://{tok}/a%252fb.html"),
            format!("angelos-preview://{tok}/a%255cb.html"),
            format!("angelos-preview://{tok}/a%2500b.html"),
        ] {
            assert_eq!(preview_scheme_relative_path(tok, &attack), None, "expected reject for {attack}");
        }
    }

    #[test]
    fn scheme_path_resolution_enforces_project_root_and_exact_file_mode() {
        let tok = "deadbeef01234567";
        // Project root mode: sibling CSS, JS, and image all resolve inside the project folder.
        for (rel, expected) in [
            ("index-v7.19.html", "/srv/proj/index-v7.19.html"),
            ("style.css", "/srv/proj/style.css"),
            ("app.js", "/srv/proj/app.js"),
            ("assets/logo.png", "/srv/proj/assets/logo.png"),
        ] {
            let url = preview_scheme_url(tok, rel).unwrap();
            assert_eq!(
                resolve_preview_scheme_path(tok, &url, "/srv/proj", None).as_deref(),
                Some(expected)
            );
        }
        // Exact-file-only mode: ONLY the single named file is served; siblings are blocked.
        let exact = "/tmp/index-v7.19.html";
        let exact_url = preview_scheme_url(tok, "index-v7.19.html").unwrap();
        assert_eq!(
            resolve_preview_scheme_path(tok, &exact_url, exact, Some(exact)).as_deref(),
            Some(exact)
        );
        for sibling in ["style.css", "app.js", "sub/index-v7.19.html", "other.html"] {
            let url = preview_scheme_url(tok, sibling).unwrap();
            assert_eq!(
                resolve_preview_scheme_path(tok, &url, exact, Some(exact)),
                None,
                "exact-file mode must reject sibling {sibling}"
            );
        }
    }

    #[test]
    fn scheme_navigation_and_request_policy_enforces_isolation() {
        let tok = "0123456789abcdef";
        let origin = preview_scheme_origin(tok).unwrap();
        let same = preview_scheme_url(tok, "index-v7.19.html").unwrap();
        let sibling = preview_scheme_url(tok, "other.html").unwrap();
        let other_tab = preview_scheme_url("fedcba9876543210", "index.html").unwrap();

        assert_eq!(
            preview_navigation_decision(origin.clone(), same.clone(), true, false),
            PreviewNavigationDecision::Allow
        );
        assert_eq!(
            preview_navigation_decision(origin.clone(), sibling, true, true),
            PreviewNavigationDecision::Allow
        );
        // Cross-tab scheme navigation and subframes are blocked.
        assert_eq!(
            preview_navigation_decision(origin.clone(), other_tab.clone(), true, true),
            PreviewNavigationDecision::Block
        );
        assert_eq!(
            preview_navigation_decision(origin.clone(), same.clone(), false, false),
            PreviewNavigationDecision::Block,
            "file previews block subframes (frame-src 'none')"
        );
        // User-gesture non-loopback http(s) links hand off to the browser; non-gesture blocks.
        assert_eq!(
            preview_navigation_decision(origin.clone(), "https://example.com/docs".into(), true, true),
            PreviewNavigationDecision::OpenInBrowser { url: "https://example.com/docs".into() }
        );
        assert_eq!(
            preview_navigation_decision(origin.clone(), "https://example.com/docs".into(), true, false),
            PreviewNavigationDecision::Block
        );
        // Loopback, file:, javascript:, data: are always blocked, even on user gesture.
        for blocked in [
            "http://127.0.0.1:8642/api/fs/list",
            "http://localhost:5173/",
            "http://[::1]:3000/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
        ] {
            assert_eq!(
                preview_navigation_decision(origin.clone(), blocked.into(), true, true),
                PreviewNavigationDecision::Block,
                "expected block for {blocked}"
            );
        }
        // Subresources: same-tab scheme and https CDN allowed; http, loopback, cross-tab blocked.
        assert!(preview_request_allowed(origin.clone(), preview_scheme_url(tok, "app.js").unwrap(), false));
        assert!(preview_request_allowed(origin.clone(), "https://cdn.example.com/chart.js".into(), false));
        assert!(!preview_request_allowed(origin.clone(), "http://cdn.example.com/chart.js".into(), false));
        assert!(!preview_request_allowed(origin.clone(), "https://localhost:8443/x.js".into(), false));
        assert!(!preview_request_allowed(origin.clone(), other_tab, false));
    }

    #[test]
    fn bare_dotted_filename_resolves_against_session_dir_only_with_file_provenance() {
        let remote = gw("remote", "wss://gw.example/api/ws");
        // Regression (claude m6): in the URL bar (no file provenance), real TLDs like `.rs`, `.sh`,
        // `.py` resolve as web hosts, never hijacked as local files.
        for (input, expected_url) in [
            ("docs.rs", "https://docs.rs/"),
            ("example.sh", "https://example.sh/"),
            ("foo.py", "https://foo.py/"),
            ("example.com", "https://example.com/"),
            ("app.v2.example.dev/home", "https://app.v2.example.dev/home"),
        ] {
            assert!(
                matches!(resolve(input, &remote), PreviewTarget::Web { url, .. } if url == expected_url),
                "expected Web({expected_url}) for {input}, got {:?}",
                resolve(input, &remote)
            );
        }
        // With file provenance, bare filenames always resolve against `cwd`.
        for (input, expected_path) in [
            ("index-v7.19.html", "/srv/app/index-v7.19.html"),
            ("docs.rs", "/srv/app/docs.rs"),
            ("foo.py", "/srv/app/foo.py"),
            ("demo.io", "/srv/app/demo.io"),
        ] {
            assert_eq!(
                resolve_preview_file_target(input.into(), Some("/srv/app".into())),
                PreviewTarget::File { path: expected_path.into() }
            );
        }
        assert!(matches!(
            resolve_preview_file_target("file:///etc/passwd".into(), Some("/srv/app".into())),
            PreviewTarget::Unsupported { .. }
        ));
        assert!(matches!(
            resolve_preview_file_target("../etc/passwd".into(), Some("/srv/app".into())),
            PreviewTarget::Unsupported { .. }
        ));
    }

    #[test]
    fn gateway_own_api_port_is_refused_in_local_web_preview() {
        let local = GatewayConfig { runs_on_this_mac: true, ..gw("remote", "ws://127.0.0.1:8642/api/ws") };
        let mut ssh = gw("ssh", "ws://127.0.0.1:0/api/ws");
        ssh.ssh_remote_port = Some(9123);
        let remote = gw("remote", "wss://gw.example:8443/api/ws");
        assert!(
            matches!(resolve("http://127.0.0.1:8642/", &local), PreviewTarget::Unsupported { .. }),
            "must refuse the local gateway's own API/dashboard port"
        );
        assert!(
            matches!(resolve("http://localhost:8642/dashboard", &local), PreviewTarget::Unsupported { .. }),
            "must refuse localhost alias of the gateway API port"
        );
        assert!(
            matches!(resolve("http://127.0.0.1:5173/", &local), PreviewTarget::Web { forward_port: None, .. }),
            "other local dev-server ports still load"
        );
        // Union of configured + discovered ports + remote gateway origin are all reserved.
        let gateways = vec![local, ssh, remote];
        assert!(is_reserved_gateway_web_url("http://127.0.0.1:8642/".into(), gateways.clone(), vec![54321]));
        assert!(is_reserved_gateway_web_url("http://localhost:9123/api/ws".into(), gateways.clone(), vec![54321]));
        assert!(is_reserved_gateway_web_url("http://127.0.0.1:54321/".into(), gateways.clone(), vec![54321]));
        assert!(is_reserved_gateway_web_url("https://gw.example:8443/dashboard".into(), gateways.clone(), vec![54321]));
        assert!(!is_reserved_gateway_web_url("http://127.0.0.1:5173/".into(), gateways.clone(), vec![54321]));
        assert!(!is_reserved_gateway_web_url("https://example.com/".into(), gateways, vec![54321]));
    }

    #[test]
    fn synthetic_https_origin_formats_parses_confines_and_isolates_tabs() {
        let tok = "550e8400-e29b-41d4-a716-446655440000";
        let other = "660e8400-e29b-41d4-a716-446655440000";
        let mode = PreviewOriginMode::SyntheticHttps;
        let origin = preview_file_origin(tok.into(), mode).expect("valid synthetic origin");
        assert_eq!(origin, format!("https://{tok}.angelos-preview.invalid"));

        let proj_root = choose_preview_file_root(
            "/srv/proj/pages/index-v7.19.html".into(),
            vec!["/srv/proj".into()],
            vec!["/Users/ana/.hermes".into()],
        )
        .expect("project root");
        let entry = preview_file_entry_url(proj_root.clone(), tok.into(), mode).expect("entry url");
        assert_eq!(entry, format!("https://{tok}.angelos-preview.invalid/pages/index-v7.19.html"));
        assert!(is_preview_synthetic_url(entry.clone()));
        assert!(is_preview_synthetic_url(format!("https://{other}.angelos-preview.invalid/secret.html")));
        assert!(!is_preview_synthetic_url(format!("https://{tok}.angelos-preview.invalid.evil.com/index.html")));
        assert_eq!(
            preview_file_request_path(proj_root.clone(), tok.into(), mode, format!("{entry}?v=2#top")).as_deref(),
            Some("/srv/proj/pages/index-v7.19.html")
        );
        assert_eq!(
            preview_file_request_path(
                proj_root.clone(),
                tok.into(),
                mode,
                format!("https://{tok}.angelos-preview.invalid/style.css")
            )
            .as_deref(),
            Some("/srv/proj/style.css")
        );

        // Exact-file mode allows only the opened file, rejecting siblings.
        let exact = choose_preview_file_root("/tmp/demo.html".into(), vec!["/tmp".into()], vec![]).unwrap();
        assert!(matches!(exact, PreviewRoot::ExactFile { .. }));
        assert_eq!(
            preview_file_request_path(
                exact.clone(),
                tok.into(),
                mode,
                format!("https://{tok}.angelos-preview.invalid/demo.html")
            )
            .as_deref(),
            Some("/tmp/demo.html")
        );
        assert_eq!(
            preview_file_request_path(
                exact,
                tok.into(),
                mode,
                format!("https://{tok}.angelos-preview.invalid/sibling.css")
            ),
            None
        );

        // Reject spoofed host, uppercase/wrong token, ports, userinfo, http, traversal, double-encoding.
        for bad in [
            format!("https://{other}.angelos-preview.invalid/pages/index-v7.19.html"),
            format!("https://{}.angelos-preview.invalid/pages/index-v7.19.html", tok.to_ascii_uppercase()),
            format!("https://{tok}.angelos-preview.invalid.evil.com/pages/index-v7.19.html"),
            format!("https://sub.{tok}.angelos-preview.invalid/pages/index-v7.19.html"),
            format!("https://{tok}.angelos-preview.invalid:8443/pages/index-v7.19.html"),
            format!("https://user@{tok}.angelos-preview.invalid/pages/index-v7.19.html"),
            format!("http://{tok}.angelos-preview.invalid/pages/index-v7.19.html"),
            format!("https://{tok}.angelos-preview.invalid/../etc/passwd"),
            format!("https://{tok}.angelos-preview.invalid/%2e%2e/etc/passwd"),
            format!("https://{tok}.angelos-preview.invalid/%252e%252e/etc/passwd"),
            format!("https://{tok}.angelos-preview.invalid/a%2fb.html"),
            format!("angelos-preview://{tok}/pages/index-v7.19.html"),
        ] {
            assert_eq!(
                preview_file_request_path(proj_root.clone(), tok.into(), mode, bad.clone()),
                None,
                "expected reject for {bad}"
            );
        }

        // Navigation & subresource policy for synthetic HTTPS file tabs.
        let other_tab_url = format!("https://{other}.angelos-preview.invalid/secret.html");
        assert_eq!(preview_navigation_decision(origin.clone(), entry.clone(), true, false), PreviewNavigationDecision::Allow);
        assert_eq!(preview_navigation_decision(origin.clone(), entry.clone(), false, false), PreviewNavigationDecision::Block);
        assert_eq!(preview_navigation_decision(origin.clone(), other_tab_url.clone(), true, true), PreviewNavigationDecision::Block);
        assert_eq!(
            preview_navigation_decision(origin.clone(), "https://example.com/docs".into(), true, true),
            PreviewNavigationDecision::OpenInBrowser { url: "https://example.com/docs".into() }
        );
        assert_eq!(
            preview_navigation_decision(origin.clone(), "http://127.0.0.1:8642/".into(), true, true),
            PreviewNavigationDecision::Block
        );
        assert!(preview_request_allowed(origin.clone(), format!("https://{tok}.angelos-preview.invalid/app.js"), false));
        assert!(preview_request_allowed(origin.clone(), "https://cdn.example.com/chart.js".into(), false));
        assert!(!preview_request_allowed(origin.clone(), "http://cdn.example.com/chart.js".into(), false));
        assert!(!preview_request_allowed(origin.clone(), "https://localhost:8443/x.js".into(), false));
        assert!(!preview_request_allowed(origin.clone(), other_tab_url.clone(), false));

        // Web tabs and URL resolution must also refuse synthetic preview hosts.
        let web_origin = "https://example.com".to_owned();
        assert!(!preview_request_allowed(web_origin.clone(), other_tab_url.clone(), false));
        assert_eq!(
            preview_navigation_decision(web_origin, other_tab_url.clone(), true, true),
            PreviewNavigationDecision::Block
        );
        assert!(!preview_subframe_allowed(other_tab_url.clone()));
        let remote = gw("remote", "wss://gw.example/api/ws");
        assert!(matches!(resolve(&other_tab_url, &remote), PreviewTarget::Unsupported { .. }));
    }

    #[test]
    fn markdown_file_links_follow_the_document_folder() {
        let resolve = |link: &str| resolve_markdown_file_link("/srv/docs/a.md".into(), link.into());
        assert_eq!(resolve("./b.md#intro").as_deref(), Some("/srv/docs/b.md"));
        assert_eq!(resolve("img/a.png").as_deref(), Some("/srv/docs/img/a.png"));
        assert_eq!(resolve("/srv/b.md").as_deref(), Some("/srv/b.md"));
        assert_eq!(resolve("../b.md"), None);
        assert_eq!(resolve("file:///b.md"), None);
    }

    #[test]
    fn file_classification_content_type_project_selection_and_stat_decision() {
        assert_eq!(classify_file_preview("/srv/app/index-v7.19.html".into()), FilePreviewKind::WebDocument);
        assert_eq!(classify_file_preview("/srv/app/chart.SVG".into()), FilePreviewKind::WebDocument);
        assert_eq!(classify_file_preview("/srv/app/doc.pdf".into()), FilePreviewKind::BinaryRenderable);
        assert_eq!(classify_file_preview("/srv/app/logo.png".into()), FilePreviewKind::BinaryRenderable);
        assert_eq!(classify_file_preview("/srv/app/main.rs".into()), FilePreviewKind::SourceOnly);
        for path in ["notes.md", "/srv/README.MARKDOWN?x", "a.mdown#heading"] {
            assert_eq!(classify_file_preview(path.into()), FilePreviewKind::Markdown);
        }
        assert_eq!(classify_file_preview("a.txt".into()), FilePreviewKind::SourceOnly);

        let html = preview_content_type("/srv/app/index.html".into(), "application/octet-stream".into());
        assert_eq!(html.mime_type, "text/html");
        assert_eq!(html.encoding.as_deref(), Some("utf-8"));
        assert_eq!(html.header_value, "text/html; charset=utf-8");

        let png = preview_content_type("/srv/app/logo.png".into(), "image/png".into());
        assert_eq!(png.mime_type, "image/png");
        assert_eq!(png.encoding, None);
        assert_eq!(png.header_value, "image/png");

        let js = preview_content_type("/srv/app/app.mjs".into(), "".into());
        assert_eq!(js.mime_type, "text/javascript");
        assert_eq!(js.encoding.as_deref(), Some("utf-8"));
        assert_eq!(js.header_value, "text/javascript; charset=utf-8");

        // Project folder selection skips archived projects and forbidden roots in owns_cwd fallback.
        let stored = vec![
            ProjectInfo {
                id: "p-ok".into(),
                name: "Demo".into(),
                primary_path: Some("/srv/proj".into()),
                archived: false,
                folders: vec!["/srv/proj/extra".into()],
            },
            ProjectInfo {
                id: "p-home".into(),
                name: "Home".into(),
                primary_path: Some("/Users/ana".into()),
                archived: false,
                folders: vec![],
            },
        ];
        assert_eq!(
            select_preview_project_folders(
                vec![],
                stored.clone(),
                "s1".into(),
                Some("/srv/proj/sub".into()),
                vec!["/Users/ana/.hermes".into()],
            ),
            vec!["/srv/proj".to_owned(), "/srv/proj/extra".to_owned()]
        );
        assert!(select_preview_project_folders(
            vec![],
            stored,
            "s2".into(),
            Some("/Users/ana/notes".into()),
            vec!["/Users/ana/.hermes".into()],
        )
        .is_empty());

        // Stat decision matches baseline / unchanged / changed / missed-baseline semantics.
        assert_eq!(preview_stat_decision(None, false, "s1".into()), PreviewStatDecision::BaselineSet);
        assert_eq!(preview_stat_decision(Some("s1".into()), false, "s1".into()), PreviewStatDecision::Unchanged);
        assert_eq!(preview_stat_decision(Some("s1".into()), false, "s2".into()), PreviewStatDecision::Changed);
        assert_eq!(preview_stat_decision(None, true, "s1".into()), PreviewStatDecision::Changed);
    }
}
