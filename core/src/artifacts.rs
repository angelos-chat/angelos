//! The session's generated files, found in its transcript the way Hermes Desktop's Artifacts
//! view finds them (`apps/desktop/src/app/artifacts/artifact-utils.ts`): `MEDIA:` tags, Markdown
//! images and links, URLs and absolute paths in assistant text; for tool rows, the text of
//! producer tools (`create_*`, `*_download`, `write_*`, …) and of `terminal`, and the string
//! values of their JSON payloads under artifact-shaped keys (`saved_to`, `output_path`, …).
//!
//! The desktop scanner is regular-expression based; this is a hand-written port of the same
//! rules. Known narrowing: a bare `MEDIA:` path ends at the first space (desktop also accepts
//! spaces inside a name when an extension follows).

use std::collections::HashSet;

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ArtifactKind {
    /// An image (by extension, or a `data:image/` URL).
    Image,
    /// A file on the gateway host.
    File,
    /// An `http(s)` link.
    Link,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Artifact {
    pub kind: ArtifactKind,
    /// The path or URL as the transcript names it.
    pub value: String,
    /// Its last path segment.
    pub label: String,
    /// Unix seconds of the message that named it first.
    pub timestamp: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ArtifactScan {
    /// Newest first.
    pub artifacts: Vec<Artifact>,
    pub scanned_messages: u32,
    /// False when the scan stopped at its page budget before the oldest message.
    pub complete: bool,
}

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp"];
const FILE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "pdf", "txt", "json", "md", "csv", "xls", "xlsx", "doc", "docx", "ppt",
    "pptx", "html", "htm", "zip", "tar", "gz", "avi", "flac", "m4a", "mkv", "mp3", "ogg", "opus", "wav", "webm", "mp4", "mov",
];
const STRONG_KEYS: &[&str] = &[
    "artifact_file", "artifact_image", "artifact_path", "artifact_url", "file_created", "file_modified", "file_written",
    "files_created", "files_modified", "files_written", "generated_file", "generated_image", "generated_path",
    "generated_url", "media_tag", "output_file", "output_path", "output_url", "result_file", "result_path", "result_url",
    "saved_to", "screenshot_path",
];
const PRODUCER_KEYS: &[&str] = &[
    "artifact", "artifacts", "artifact_file", "artifact_image", "artifact_path", "artifact_url", "attachment", "attachments",
    "attachment_file", "attachment_image", "attachment_path", "attachment_url", "download", "downloads", "download_file",
    "download_path", "download_url", "audio", "image", "video", "audio_file", "audio_path", "audio_url", "image_file",
    "image_path", "image_url", "video_file", "video_path", "video_url", "file_path", "local_path", "media", "media_file",
    "media_path", "media_url", "path",
];
const PRODUCER_WORDS: &[&str] = &[
    "create", "creation", "download", "export", "generate", "generation", "patch", "render", "save", "speech", "tts", "write",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Provenance {
    Text,
    FileKey,
    ExplicitMedia,
}

/// Most artifacts one scan keeps (the scan then reports itself incomplete).
pub const MAX_ARTIFACTS: usize = 2_000;
/// An inline `data:` value longer than this is dropped (its bytes would cross into the app).
pub const MAX_DATA_URL_CHARS: usize = 4_096;

#[derive(Default)]
pub(crate) struct Scanner {
    found: Vec<Artifact>,
    seen: HashSet<String>,
    scanned: u32,
    capped: bool,
    /// When `true` (desktop Preview composer row), also inspect `tool_args`/`arguments` and accept
    /// bare/relative filenames with explicit file provenance. Kept `false` for shared UniFFI
    /// callers (`artifacts_in_messages`, `session_artifacts`) so mobile never receives relative
    /// paths that `openArtifact` refuses.
    allow_relative_provenance: bool,
}

impl Scanner {
    pub(crate) fn with_relative_provenance() -> Self {
        Self { allow_relative_provenance: true, ..Self::default() }
    }

    /// Scan one transcript row (REST `/messages` row or `session.transcript` row).
    pub(crate) fn message(&mut self, message: &Value) {
        self.scanned += 1;
        let role = message.get("role").and_then(Value::as_str).unwrap_or_default();
        if role != "assistant" && role != "tool" {
            return;
        }
        let timestamp = message.get("timestamp").and_then(Value::as_f64).filter(|t| *t > 0.0).map(|t| if t > 1e10 { t / 1000.0 } else { t });
        let mut found = Vec::new();
        collect_message(message, role, self.allow_relative_provenance, &mut |value, provenance| {
            found.push((value, provenance));
        });
        for (candidate, provenance) in found {
            let value = normalize_value(&decode_media_href(&candidate));
            if value.is_empty() || (value.starts_with("data:") && value.len() > MAX_DATA_URL_CHARS) {
                continue;
            }
            let identity = link_identity(&value).unwrap_or_else(|| value.clone());
            if !looks_like_artifact(&value, provenance, self.allow_relative_provenance) || self.seen.contains(&identity) {
                continue;
            }
            if self.found.len() >= MAX_ARTIFACTS {
                self.capped = true;
                continue;
            }
            self.seen.insert(identity);
            self.found.push(Artifact { kind: kind_of(&value), label: label_of(&value), value, timestamp });
        }
    }

    pub(crate) fn finish(mut self, complete: bool) -> ArtifactScan {
        // Pages arrive newest first, rows inside a page oldest first: order by time, newest first.
        self.found.sort_by(|a, b| b.timestamp.unwrap_or(0.0).total_cmp(&a.timestamp.unwrap_or(0.0)));
        ArtifactScan { artifacts: self.found, scanned_messages: self.scanned, complete: complete && !self.capped }
    }
}

/// Artifacts in `messages_json` (a JSON array of transcript rows), for callers holding a
/// transcript already. Preserves mobile compatibility by returning only absolute/prefixed file
/// paths and URLs (never bare relative filenames).
#[uniffi::export]
pub fn artifacts_in_messages(messages_json: String) -> ArtifactScan {
    scan_messages_json(&messages_json, Scanner::default())
}

/// Like `artifacts_in_messages`, but also inspects `tool_args`/`arguments` and preserves bare or
/// relative filenames with explicit file provenance (`write_file`, `patch`, `MEDIA:`) for callers
/// that resolve them against the session `cwd` (desktop Preview composer row).
pub fn artifacts_in_messages_with_file_provenance(messages_json: &str) -> ArtifactScan {
    scan_messages_json(messages_json, Scanner::with_relative_provenance())
}

fn scan_messages_json(messages_json: &str, mut scanner: Scanner) -> ArtifactScan {
    if let Ok(Value::Array(rows)) = serde_json::from_str::<Value>(messages_json) {
        for row in &rows {
            scanner.message(row);
        }
    }
    scanner.finish(true)
}

fn message_text(message: &Value) -> String {
    for key in ["content", "text", "context"] {
        if let Some(text) = message.get(key).and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
            return text.to_owned();
        }
    }
    String::new()
}

fn collect_message(message: &Value, role: &str, allow_relative: bool, push: &mut dyn FnMut(String, Provenance)) {
    let text = message_text(message);
    if role == "assistant" {
        collect_text(&text, allow_relative, push);
        return;
    }
    let name = message
        .get("tool_name")
        .or_else(|| message.get("name"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let producer = is_producer_tool(&name);
    let terminal = name == "terminal";
    if !text.is_empty() && (producer || terminal) {
        collect_text(&text, allow_relative, push);
    }
    if name == "browser_vision" {
        for line in text.split('\n') {
            if let Some(at) = line.find("Screenshot path:") {
                let value = line[at + "Screenshot path:".len()..].trim();
                if !value.is_empty() && !value.contains(['<', '>']) {
                    push(value.to_owned(), Provenance::FileKey);
                }
            }
        }
    }
    let mut payloads: Vec<Value> = Vec::new();
    for candidate in [Some(text.clone()), untrusted_payload(&text)].into_iter().flatten() {
        if let Ok(parsed) = serde_json::from_str::<Value>(candidate.trim()) {
            if !parsed.is_null() && !candidate.trim().is_empty() {
                payloads.push(parsed);
            }
        }
    }
    if let Some(content) = message.get("content").filter(|c| c.is_object() || c.is_array()) {
        let structured = match content.get("_multimodal") {
            Some(Value::Bool(true)) => content.get("meta").cloned(),
            _ => Some(content.clone()),
        };
        payloads.extend(structured);
    }
    if allow_relative {
        for key in ["tool_args", "arguments"] {
            if let Some(raw) = message.get(key) {
                match raw {
                    Value::String(s) if !s.trim().is_empty() => {
                        if let Ok(parsed) = serde_json::from_str::<Value>(s.trim()) {
                            if parsed.is_object() || parsed.is_array() {
                                payloads.push(parsed);
                            }
                        }
                    }
                    Value::Object(_) | Value::Array(_) => payloads.push(raw.clone()),
                    _ => {}
                }
            }
        }
    }
    for parsed in payloads {
        strings_at(&parsed, &mut Vec::new(), &mut |value, segments| {
            let shell = terminal && segments.iter().any(|s| matches!(s.to_ascii_lowercase().as_str(), "output" | "stdout" | "path"));
            let explicit_key = segments.iter().any(|s| {
                let s = s.to_ascii_lowercase();
                STRONG_KEYS.contains(&s.as_str()) || (producer && PRODUCER_KEYS.contains(&s.as_str()))
            });
            if !shell && !explicit_key {
                return;
            }
            if shell {
                collect_text(value, allow_relative, push);
                return;
            }
            for media in media_tag_values(value) {
                push(unquote(&media), Provenance::ExplicitMedia);
            }
            let normalized = normalize_value(&decode_media_href(value));
            if !normalized.is_empty() && looks_like_artifact(&normalized, Provenance::FileKey, allow_relative) {
                push(normalized, Provenance::FileKey);
            }
        });
    }
}

/// Every string in `v` with its key path (array indices dropped, as desktop drops them).
fn strings_at(v: &Value, path: &mut Vec<String>, f: &mut dyn FnMut(&str, &[String])) {
    match v {
        Value::String(s) => f(s, path),
        Value::Array(items) => items.iter().for_each(|item| strings_at(item, path, f)),
        Value::Object(map) => {
            for (key, child) in map {
                path.push(key.clone());
                strings_at(child, path, f);
                path.pop();
            }
        }
        _ => {}
    }
}

/// The payload inside `<untrusted_tool_result …>…</untrusted_tool_result>` (after its header).
fn untrusted_payload(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix("<untrusted_tool_result")?;
    let open_end = rest.find('>')? + 1;
    let inner = &rest[open_end..];
    let close = inner.rfind("</untrusted_tool_result>")?;
    let wrapped = inner[..close].trim();
    Some(match wrapped.find("\n\n") {
        Some(i) => wrapped[i + 2..].trim().to_owned(),
        None => wrapped.to_owned(),
    })
}

fn is_producer_tool(name: &str) -> bool {
    name.starts_with("bfl_flux3_") || name.split('_').any(|word| PRODUCER_WORDS.contains(&word))
}

fn collect_text(text: &str, allow_relative: bool, push: &mut dyn FnMut(String, Provenance)) {
    for value in media_tag_values(text) {
        push(unquote(&value), Provenance::ExplicitMedia);
    }
    for (bang, href) in markdown_links(text) {
        if bang {
            push(href, Provenance::Text);
        } else {
            let value = decode_media_href(&href);
            if looks_like_artifact(&value, Provenance::Text, allow_relative) {
                push(value, Provenance::Text);
            }
        }
    }
    for url in urls(text) {
        if looks_like_artifact(&url, Provenance::Text, allow_relative) {
            push(url, Provenance::Text);
        }
    }
    for path in bare_paths(text) {
        push(path, Provenance::Text);
    }
}

/// One `MEDIA:` tag in a text: its byte range (with the quote or backtick wrapping it, when the
/// same one closes it) and its raw value, quotes intact.
pub(crate) struct MediaTag {
    pub start: usize,
    pub end: usize,
    pub value: String,
}

/// `MEDIA:` tags (`parts.ts:289` `mediaTagValues`): quoted values whole, bare ones up to the
/// next space or quote, shedding trailing sentence punctuation; non-paths dropped.
pub(crate) fn media_tags(text: &str) -> Vec<MediaTag> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find("MEDIA:") {
        let at = from + found;
        from = at + 6;
        let rest = &text[from..];
        let after = rest.trim_start_matches([' ', '\t']);
        let value_start = from + (rest.len() - after.len());
        let Some(first) = after.chars().next() else { break };
        let value = if matches!(first, '`' | '"' | '\'') {
            match after[1..].find(|c: char| c == first || c == '\n') {
                Some(end) if after[1..].as_bytes()[end] as char == first => after[..end + 2].to_owned(),
                _ => continue,
            }
        } else {
            let end = after.find(|c: char| c.is_whitespace() || c == '`' || c == '"').unwrap_or(after.len());
            let raw = &after[..end];
            raw.trim_end_matches(['.', ',', ';', ':', '!', '?']).to_owned()
        };
        let path = unquote(&value);
        if path.contains('/') || path.contains('\\') || has_dot_extension(&path) {
            let (mut start, mut end) = (at, value_start + value.len());
            let bytes = text.as_bytes();
            if start > 0 && end < bytes.len() && bytes[start - 1] == bytes[end] && matches!(bytes[end], b'`' | b'"' | b'\'') {
                start -= 1;
                end += 1;
            }
            out.push(MediaTag { start, end, value });
        }
    }
    out
}

fn media_tag_values(text: &str) -> Vec<String> {
    media_tags(text).into_iter().map(|t| t.value).collect()
}

fn has_dot_extension(s: &str) -> bool {
    let b = s.as_bytes();
    b.windows(2).any(|w| w[0] == b'.' && w[1] != b'.')
}

pub(crate) fn unquote(value: &str) -> String {
    let t = value.trim();
    let mut chars = t.chars();
    if let (Some(first), Some(last)) = (chars.next(), t.chars().last()) {
        if t.len() >= 2 && first == last && matches!(first, '"' | '\'' | '`') {
            return t[1..t.len() - 1].to_owned();
        }
    }
    t.trim_end_matches(['`', '"', '\'', '*', '_']).to_owned()
}

/// `[label](href)` and `![alt](href)` (href: no whitespace, no `)`); `(is_image, href)`.
fn markdown_links(text: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(close) = text[i + 1..].find(']') {
                let label_end = i + 1 + close;
                let image = i > 0 && bytes[i - 1] == b'!';
                let label_ok = image || close > 0;
                if label_ok && bytes.get(label_end + 1) == Some(&b'(') {
                    let href_start = label_end + 2;
                    let href_len = text[href_start..].find(|c: char| c == ')' || c.is_whitespace()).unwrap_or(text.len() - href_start);
                    if href_len > 0 && bytes.get(href_start + href_len) == Some(&b')') {
                        out.push((image, text[href_start..href_start + href_len].to_owned()));
                        i = href_start + href_len + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out
}

/// `https?://[^\s<>"')\`\\]+`. A backslash ends the URL too: tool output kept as escaped JSON text
/// spells `"http://h:1"` as `\"http://h:1\"`, and WHATWG parsing would accept the stray `\`.
fn urls(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("http") {
        let candidate = &rest[at..];
        let scheme = if candidate.starts_with("https://") { 8 } else if candidate.starts_with("http://") { 7 } else { 0 };
        if scheme == 0 {
            rest = &rest[at + 4..];
            continue;
        }
        let end = candidate.find(|c: char| c.is_whitespace() || "<>\"')`\\".contains(c)).unwrap_or(candidate.len());
        if end > scheme {
            out.push(candidate[..end].to_owned());
        }
        rest = &candidate[end.max(scheme)..];
    }
    out
}

/// Absolute-looking paths (`/…`, `~/…`, `./…`, `../…`, `\\…`, `C:\…`) at the start of the text or
/// after whitespace or an opening `(`, `"`, `'`, `` ` ``; they end at whitespace, a quote or `<>`.
fn bare_paths(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (n, (i, c)) in chars.iter().enumerate() {
        let boundary = n == 0 || {
            let prev = chars[n - 1].1;
            prev.is_whitespace() || "(\"'`".contains(prev)
        };
        if !boundary {
            continue;
        }
        let rest = &text[*i..];
        let starts = *c == '/'
            || rest.starts_with("~/")
            || rest.starts_with("~\\")
            || rest.starts_with("./")
            || rest.starts_with(".\\")
            || rest.starts_with("../")
            || rest.starts_with("..\\")
            || rest.starts_with("\\\\")
            || (rest.len() > 2 && rest.as_bytes()[0].is_ascii_alphabetic() && rest.as_bytes()[1] == b':' && matches!(rest.as_bytes()[2], b'/' | b'\\'));
        if !starts {
            continue;
        }
        let end = rest.find(|c: char| c.is_whitespace() || "\"'`<>".contains(c)).unwrap_or(rest.len());
        if end > 1 {
            out.push(rest[..end].to_owned());
        }
    }
    out
}

/// `#media:<encoded path>` hrefs (chat's own file links) back to the path.
fn decode_media_href(value: &str) -> String {
    match value.strip_prefix("#media:") {
        Some(encoded) => url::form_urlencoded::parse(format!("x={}", encoded.replace('+', "%2B")).as_bytes())
            .next()
            .map(|(_, v)| v.into_owned())
            .unwrap_or_else(|| encoded.to_owned()),
        None => value.to_owned(),
    }
}

/// Desktop's `normalizeValue`: strip up to three layers of matching quotes, then trailing
/// emphasis and sentence punctuation.
fn normalize_value(value: &str) -> String {
    let mut t = value.trim().to_owned();
    for _ in 0..3 {
        let first = t.chars().next();
        if t.len() >= 2 && first.is_some_and(|q| matches!(q, '"' | '\'' | '`')) && t.ends_with(first.unwrap()) {
            t = t[1..t.len() - 1].trim().to_owned();
        } else {
            break;
        }
    }
    t.trim_end_matches(['`', '*']).trim_end_matches([')', ',', '.', ';']).to_owned()
}

fn extension(value: &str) -> Option<String> {
    let path = value.split(['?', '#']).next().unwrap_or(value);
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (_, ext) = name.rsplit_once('.')?;
    (!ext.is_empty() && ext.len() <= 8).then(|| ext.to_ascii_lowercase())
}

fn is_file_path(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let b = lower.as_bytes();
    lower.starts_with("file:")
        || lower.starts_with('/')
        || lower.starts_with("~/")
        || lower.starts_with("~\\")
        || lower.starts_with("./")
        || lower.starts_with(".\\")
        || lower.starts_with("../")
        || lower.starts_with("..\\")
        || lower.starts_with("\\\\")
        || (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\'))
}

/// pip's own downloads and cache (`artifact-utils.ts:65` `isPythonPackageDownload`).
fn is_python_package_download(value: &str) -> bool {
    let path = value.replace('\\', "/").to_ascii_lowercase();
    let path = path.split('?').next().unwrap_or(&path);
    ["/.cache/pip/", "/library/caches/pip/", "/appdata/local/pip/cache/"].iter().any(|d| path.contains(d))
        || path.ends_with(".whl")
        || path.ends_with(".whl.metadata")
        || ((value.starts_with("http://") || value.starts_with("https://"))
            && path.contains("/packages/")
            && [".tar.gz", ".tar.bz2", ".zip", ".egg", ".tar.gz.metadata", ".zip.metadata"].iter().any(|e| path.ends_with(e)))
}

/// A bare or relative filename (`index-v7.19.html`, `dist/index.html`) that arrived with
/// explicit file provenance (`MEDIA:` tag or a producer tool's file-path field). Rejects URI
/// schemes, control/whitespace chars, and `..` traversal segments.
fn is_relative_file_name(value: &str) -> bool {
    if value.is_empty()
        || value.starts_with('-')
        || value.contains("://")
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("file:")
        || lower.starts_with("data:")
        || lower.starts_with("javascript:")
        || lower.starts_with("about:")
        || lower.starts_with("mailto:")
    {
        return false;
    }
    let unified = value.replace('\\', "/");
    if unified.starts_with('/') || unified.ends_with('/') {
        return false;
    }
    let mut has_segment = false;
    for seg in unified.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
        has_segment = true;
    }
    has_segment && has_dot_extension(&unified)
}

fn looks_like_artifact(value: &str, provenance: Provenance, allow_relative: bool) -> bool {
    if provenance != Provenance::ExplicitMedia && is_python_package_download(value) {
        return false;
    }
    if value.starts_with("http://") || value.starts_with("https://") || value.starts_with("data:image/") {
        return true;
    }
    if is_file_path(value) {
        return provenance == Provenance::ExplicitMedia || extension(value).is_some_and(|e| FILE_EXTS.contains(&e.as_str()));
    }
    if !allow_relative || !is_relative_file_name(value) {
        return false;
    }
    match provenance {
        Provenance::ExplicitMedia => true,
        Provenance::FileKey => extension(value).is_some_and(|e| FILE_EXTS.contains(&e.as_str())),
        Provenance::Text => false,
    }
}

/// What an `http(s)` link is told apart by: its parsed form without a trailing `/`, so
/// `http://h:1/` and `http://h:1` are one artifact. `None` for anything else.
pub fn link_identity(value: &str) -> Option<String> {
    if !(value.starts_with("http://") || value.starts_with("https://")) {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    Some(url.as_str().trim_end_matches('/').to_owned())
}

fn kind_of(value: &str) -> ArtifactKind {
    if value.starts_with("data:image/") || extension(value).is_some_and(|e| IMAGE_EXTS.contains(&e.as_str())) {
        ArtifactKind::Image
    } else if value.starts_with("http://") || value.starts_with("https://") {
        ArtifactKind::Link
    } else {
        ArtifactKind::File
    }
}

fn label_of(value: &str) -> String {
    if value.starts_with("data:") {
        return "Inline image".into();
    }
    if let Ok(url) = url::Url::parse(value) {
        if matches!(url.scheme(), "http" | "https") {
            return url.path_segments().and_then(|s| s.filter(|p| !p.is_empty()).last()).map(str::to_owned).unwrap_or_else(|| value.to_owned());
        }
    }
    value.rsplit(['/', '\\']).find(|p| !p.is_empty()).unwrap_or(value).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scan(rows: Value) -> Vec<(ArtifactKind, String)> {
        artifacts_in_messages(rows.to_string()).artifacts.into_iter().map(|a| (a.kind, a.value)).collect()
    }

    #[test]
    fn assistant_text_yields_media_markdown_urls_and_paths() {
        let found = scan(json!([
            {"role": "user", "content": "save it to /tmp/ignored.png", "timestamp": 1.0},
            {"role": "assistant", "timestamp": 2.0, "content": "Done: MEDIA:/srv/out/chart.png. See ![plot](/srv/out/plot.svg), \
                [report](/srv/out/report.pdf) and https://example.com/a/data.csv. Notes in /srv/out/notes.md; \
                code in /srv/out/main (no extension) and [home](https://example.com)."}
        ]));
        assert_eq!(found, vec![
            (ArtifactKind::Image, "/srv/out/chart.png".into()),
            (ArtifactKind::Image, "/srv/out/plot.svg".into()),
            (ArtifactKind::File, "/srv/out/report.pdf".into()),
            (ArtifactKind::Link, "https://example.com".into()),
            (ArtifactKind::Link, "https://example.com/a/data.csv".into()),
            (ArtifactKind::File, "/srv/out/notes.md".into()),
        ]);
    }

    #[test]
    fn producer_tools_and_payload_keys_count_but_other_tools_do_not() {
        let found = scan(json!([
            {"role": "tool", "tool_name": "read_file", "content": "{\"path\": \"/srv/a.txt\"}"},
            {"role": "tool", "tool_name": "image_generate", "content": "{\"image_path\": \"/srv/img/cat.webp\", \"prompt\": \"a cat\"}"},
            {"role": "tool", "tool_name": "write_file", "content": {"saved_to": "/srv/doc.docx"}},
            {"role": "tool", "tool_name": "terminal", "content": "{\"output\": \"wrote /srv/build/app.zip\\nDownloading https://pypi.org/packages/x/pkg-1.0-py3-none-any.whl\"}"},
            {"role": "tool", "tool_name": "browser_vision", "content": "Screenshot path: /srv/shots/s1.png"},
        ]));
        assert_eq!(found, vec![
            (ArtifactKind::Image, "/srv/img/cat.webp".into()),
            (ArtifactKind::File, "/srv/doc.docx".into()),
            (ArtifactKind::File, "/srv/build/app.zip".into()),
            (ArtifactKind::Image, "/srv/shots/s1.png".into()),
        ]);
    }

    #[test]
    fn explicit_media_tags_need_no_extension_and_duplicates_collapse() {
        let found = scan(json!([
            {"role": "assistant", "content": "MEDIA:\"/srv/out/build output\" and MEDIA:/srv/out/blob", "timestamp": 5.0},
            {"role": "assistant", "content": "again /srv/out/blob.txt MEDIA:/srv/out/blob", "timestamp": 6.0},
        ]));
        assert_eq!(found, vec![
            (ArtifactKind::File, "/srv/out/blob.txt".into()),
            (ArtifactKind::File, "/srv/out/build output".into()),
            (ArtifactKind::File, "/srv/out/blob".into()),
        ]);
    }

    /// P2-5: a scan holds a bounded list; inline image bytes never become artifacts.
    #[test]
    fn the_scan_is_bounded_and_drops_inline_image_bytes() {
        let big = format!("![x](data:image/png;base64,{})", "A".repeat(MAX_DATA_URL_CHARS));
        let rows: Vec<Value> = (0..MAX_ARTIFACTS + 5)
            .map(|i| json!({"role": "assistant", "content": format!("{big} /srv/out/f{i}.txt ![s](data:image/png;base64,AAAA)")}))
            .collect();
        let scan = artifacts_in_messages(Value::Array(rows).to_string());
        assert_eq!(scan.artifacts.len(), MAX_ARTIFACTS);
        assert!(!scan.complete, "a capped scan says so");
        assert!(scan.artifacts.iter().all(|a| a.value.len() <= MAX_DATA_URL_CHARS));
        assert_eq!(scan.artifacts.iter().filter(|a| a.value.starts_with("data:")).count(), 1, "a small inline image is kept once");
    }

    #[test]
    fn untrusted_wrappers_and_media_hrefs_are_unwrapped() {
        let wrapped = "<untrusted_tool_result source=\"x\">\nheader\n\n{\"output_file\": \"/srv/r.csv\"}\n</untrusted_tool_result>";
        let found = scan(json!([
            {"role": "tool", "tool_name": "search", "content": wrapped},
            {"role": "assistant", "content": "[file](#media:%2Fsrv%2Fmy%20file.pdf)"},
        ]));
        assert_eq!(found, vec![(ArtifactKind::File, "/srv/r.csv".into()), (ArtifactKind::File, "/srv/my file.pdf".into())]);
    }

    /// Terminal output kept as escaped JSON text (`\"http://…\"`) names the URL once in the raw
    /// text and once in the parsed payload; both are the same link, without the stray `\`.
    #[test]
    fn escaped_json_tool_output_yields_one_clean_loopback_link() {
        let content = r#"{"output": "Gateway API on \"http://127.0.0.1:45319\"\nready", "exit_code": 0}"#;
        let rows = json!([{"role": "tool", "tool_name": "terminal", "content": content}]);
        let links: Vec<String> = scan(rows.clone()).into_iter().filter(|(k, _)| *k == ArtifactKind::Link).map(|(_, v)| v).collect();
        assert_eq!(links, vec!["http://127.0.0.1:45319".to_owned()]);
        let preview: Vec<String> = artifacts_in_messages_with_file_provenance(&rows.to_string())
            .artifacts
            .into_iter()
            .filter(|a| a.kind == ArtifactKind::Link)
            .map(|a| a.value)
            .collect();
        assert_eq!(preview, vec!["http://127.0.0.1:45319".to_owned()]);
    }

    #[test]
    fn windows_paths_still_scan_with_backslashes() {
        let found = scan(json!([
            {"role": "assistant", "content": "Saved C:\\Users\\me\\out\\report.pdf and \\\\srv\\share\\deck.pptx; serving http://localhost:5173/"},
        ]));
        assert_eq!(found, vec![
            (ArtifactKind::Link, "http://localhost:5173/".into()),
            (ArtifactKind::File, "C:\\Users\\me\\out\\report.pdf".into()),
            (ArtifactKind::File, "\\\\srv\\share\\deck.pptx".into()),
        ]);
    }

    #[test]
    fn links_differing_only_by_a_trailing_slash_are_one_artifact() {
        let found = scan(json!([
            {"role": "assistant", "content": "Open http://127.0.0.1:5173/ now", "timestamp": 1.0},
            {"role": "assistant", "content": "or http://127.0.0.1:5173 and http://127.0.0.1:5173/app/ then http://127.0.0.1:5173/app", "timestamp": 2.0},
        ]));
        assert_eq!(found, vec![
            (ArtifactKind::Link, "http://127.0.0.1:5173/app/".into()),
            (ArtifactKind::Link, "http://127.0.0.1:5173/".into()),
        ]);
        assert_eq!(link_identity("http://127.0.0.1:5173/"), link_identity("http://127.0.0.1:5173"));
        assert_eq!(link_identity("/srv/a.html"), None);
    }

    #[test]
    fn shared_artifacts_scan_excludes_bare_relative_names_for_mobile_compatibility() {
        // Regression (claude m7): existing UniFFI callers (Android/iOS) refuse relative paths,
        // so `artifacts_in_messages` must NOT emit bare relative entries from `tool_args` or MEDIA.
        let rows = json!([
            {"role": "tool", "tool_name": "write_file", "tool_args": "{\"path\": \"index-v7.19.html\"}", "content": "{\"ok\": true}"},
            {"role": "tool", "tool_name": "patch", "tool_args": "{\"path\": \"dist/report.htm\"}", "content": "ok"},
            {"role": "tool", "tool_name": "write_file", "content": "{\"saved_to\": \"/srv/out/abs.html\"}"},
            {"role": "assistant", "content": "MEDIA:diagram.svg and MEDIA:/srv/out/ok.svg"},
        ]);
        let mobile_found = scan(rows.clone());
        assert_eq!(mobile_found, vec![
            (ArtifactKind::File, "/srv/out/abs.html".into()),
            (ArtifactKind::Image, "/srv/out/ok.svg".into()),
        ]);

        // Preview's file-provenance scanner captures bare relative filenames from tool_args & MEDIA
        // while still rejecting traversal and URI schemes.
        let preview_rows = json!([
            {"role": "tool", "tool_name": "write_file", "tool_args": "{\"path\": \"index-v7.19.html\"}", "content": "{\"ok\": true}"},
            {"role": "tool", "tool_name": "patch", "tool_args": "{\"path\": \"dist/report.htm\"}", "content": "ok"},
            {"role": "tool", "tool_name": "write_file", "content": "{\"saved_to\": \"sub/../escape.html\"}"},
            {"role": "tool", "tool_name": "write_file", "content": "{\"path\": \"javascript:alert(1)\"}"},
            {"role": "assistant", "content": "MEDIA:diagram.svg and plain prose index-v7.19.html"},
        ]);
        let preview_found: Vec<(ArtifactKind, String)> =
            artifacts_in_messages_with_file_provenance(&preview_rows.to_string())
                .artifacts
                .into_iter()
                .map(|a| (a.kind, a.value))
                .collect();
        assert_eq!(preview_found, vec![
            (ArtifactKind::File, "index-v7.19.html".into()),
            (ArtifactKind::File, "dist/report.htm".into()),
            (ArtifactKind::Image, "diagram.svg".into()),
        ]);
    }
}
