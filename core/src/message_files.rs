//! Files a chat message carries, taken out of its text so the app can show them as files.
//!
//! The gateway keeps files in a message's text. A reply sends one with a `MEDIA:<path>` tag, which
//! a messaging platform turns into an upload and Hermes Desktop into an inline player or file card
//! (`apps/desktop/src/lib/chat-messages/parts.ts` `renderMediaTags`; the scanner is
//! `artifacts::media_tags`). A file a user sent from a messaging platform becomes a note at the
//! start of their turn (`gateway/run.py` `_build_media_placeholder` / `_build_document_context_note`,
//! `gateway/run_inbound_transcription.py`), for example
//! `[The user sent a document: 'a.pdf'. It is saved at: /home/x/.hermes/cache/documents/a.pdf. …]`.

use std::collections::HashSet;

use crate::artifacts::{media_tags, unquote};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MessageFileKind {
    Image,
    Audio,
    Video,
    Document,
}

/// Where a transcript-derived file reference points, so apps can fetch gateway paths through the
/// gateway API, keep external `http(s)` URLs click-only (never auto-fetched), and refuse `file://`
/// URIs or other unsafe paths smuggled into remote messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MessageFileReference {
    /// Absolute POSIX path on the gateway host (e.g. `/home/user/chart.png`).
    GatewayAbsolute,
    /// Relative path on the gateway host (e.g. `out/chart.png`), resolved against session `cwd`.
    GatewayRelative,
    /// External `http://` or `https://` URL: never auto-fetch directly; open only on user action.
    ExternalUrl,
    /// Disallowed reference (`file:` URI, non-HTTP URI scheme, protocol-relative/UNC path,
    /// traversal segment, tilde path, backslash, or control character). Rejected by transcript
    /// parsers and must never be auto-fetched or opened locally.
    Unsafe,
}

/// One file a message names: where it is on the gateway host (or a URL) and what to call it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MessageFile {
    pub path: String,
    pub name: String,
    pub kind: MessageFileKind,
}

impl MessageFile {
    /// Classify where this file reference points (`classify_message_file_path`).
    pub fn reference(&self) -> MessageFileReference {
        classify_message_file_path_str(&self.path)
    }
}

fn uri_scheme(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    for (i, &b) in bytes.iter().enumerate() {
        if b == b':' {
            return Some(&s[..i]);
        }
        if !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
            return None;
        }
    }
    None
}

fn percent_decode_once(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = ((bytes[i + 1] as char).to_digit(16), (bytes[i + 2] as char).to_digit(16)) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn safe_path_segment(segment: &str) -> bool {
    if segment == ".." {
        return false;
    }
    let mut current = segment.to_owned();
    for _ in 0..4 {
        let next = percent_decode_once(&current);
        if next == current {
            return true;
        }
        if next == "." || next == ".." || next.contains(['/', '\\', '\0']) {
            return false;
        }
        current = next;
    }
    false
}

/// Classify a file path or URL carried in a chat message (`MessageFile.path`).
pub fn classify_message_file_path_str(path: &str) -> MessageFileReference {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return MessageFileReference::Unsafe;
    }
    if let Some(scheme) = uri_scheme(trimmed) {
        if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
            let rest = &trimmed[scheme.len()..];
            if let Some(authority) = rest.strip_prefix("://") {
                if !authority.starts_with(['/', '\\']) {
                    if let Ok(parsed) = url::Url::parse(trimmed) {
                        if matches!(parsed.scheme(), "http" | "https") && parsed.has_host() {
                            return MessageFileReference::ExternalUrl;
                        }
                    }
                }
            }
        }
        return MessageFileReference::Unsafe;
    }
    if trimmed.starts_with("//") || trimmed.contains('\\') {
        return MessageFileReference::Unsafe;
    }
    if trimmed.starts_with('/') {
        let segments: Vec<&str> = trimmed.split('/').collect();
        if segments.iter().any(|s| !safe_path_segment(s)) {
            return MessageFileReference::Unsafe;
        }
        if !segments.iter().any(|s| !s.is_empty() && *s != ".") {
            return MessageFileReference::Unsafe;
        }
        return MessageFileReference::GatewayAbsolute;
    }
    if trimmed.starts_with('~') {
        return MessageFileReference::Unsafe;
    }
    let segments: Vec<&str> = trimmed.split('/').collect();
    if segments.iter().any(|s| !safe_path_segment(s)) {
        return MessageFileReference::Unsafe;
    }
    if !segments.iter().any(|s| !s.is_empty() && *s != ".") {
        return MessageFileReference::Unsafe;
    }
    MessageFileReference::GatewayRelative
}

/// Classify a file reference from a chat message so apps distinguish gateway paths, click-only
/// external `http(s)` URLs, and unsafe schemes such as `file://`.
#[uniffi::export]
pub fn classify_message_file_path(path: String) -> MessageFileReference {
    classify_message_file_path_str(&path)
}

/// A message's text without its file tags or notes, and the files they named, in order.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MessageFiles {
    pub text: String,
    pub files: Vec<MessageFile>,
}

const IMAGE: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff", "heic", "svg"];
const AUDIO: &[&str] = &["mp3", "m4a", "ogg", "oga", "opus", "wav", "flac", "aac"];
const VIDEO: &[&str] = &["mp4", "mov", "webm", "mkv", "m4v", "avi"];

fn kind_of(path: &str) -> MessageFileKind {
    let ext = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    if IMAGE.contains(&ext.as_str()) {
        MessageFileKind::Image
    } else if AUDIO.contains(&ext.as_str()) {
        MessageFileKind::Audio
    } else if VIDEO.contains(&ext.as_str()) {
        MessageFileKind::Video
    } else {
        MessageFileKind::Document
    }
}

/// The path's last part, without a URL's query or fragment.
fn name_of(path: &str) -> String {
    let bare = path.split(['?', '#']).next().unwrap_or(path).trim_end_matches(['/', '\\']);
    bare.rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).unwrap_or(bare).to_owned()
}

fn file(path: &str, name: Option<&str>, kind: Option<MessageFileKind>) -> MessageFile {
    let path = path.trim().to_owned();
    let bare = path.split(['?', '#']).next().unwrap_or(&path).to_owned();
    MessageFile {
        name: name.map(str::to_owned).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| name_of(&path)),
        kind: kind.unwrap_or_else(|| kind_of(&bare)),
        path,
    }
}

/// Blank runs of more than one empty line become one (outside fenced code), and the ends are
/// trimmed: what is left where a file line or note was taken out.
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut blank, mut in_fence) = (0, false);
    for line in text.trim().split('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        }
        if !in_fence && line.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().to_owned()
}

/// A reply's `MEDIA:` tags out of its text. A tag alone on its line takes the line with it; one
/// inside a sentence leaves the file's name. Fenced code is left as it is.
#[uniffi::export]
pub fn assistant_message_files(text: String) -> MessageFiles {
    if !text.contains("MEDIA:") {
        return MessageFiles { text, files: Vec::new() };
    }
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        }
        let tags = if in_fence || trimmed.starts_with("```") || trimmed.starts_with("~~~") { Vec::new() } else { media_tags(line) };
        if tags.is_empty() {
            out.push_str(line);
            continue;
        }
        let (mut kept, mut bare, mut last) = (String::new(), String::new(), 0);
        for tag in &tags {
            if tag.start < last {
                continue;
            }
            let candidate = unquote(&tag.value);
            if classify_message_file_path_str(&candidate) == MessageFileReference::Unsafe {
                kept.push_str(&line[last..tag.end]);
                bare.push_str(&line[last..tag.end]);
                last = tag.end;
                continue;
            }
            let found = file(&candidate, None, None);
            kept.push_str(&line[last..tag.start]);
            kept.push_str(&found.name);
            bare.push_str(&line[last..tag.start]);
            last = tag.end;
            if seen.insert(found.path.clone()) {
                files.push(found);
            }
        }
        kept.push_str(&line[last..]);
        bare.push_str(&line[last..]);
        if bare.trim().is_empty() {
            continue;
        }
        out.push_str(&kept);
    }
    MessageFiles { text: tidy(&out), files }
}

/// One file note: its prefix, then how to read the rest.
enum Note {
    /// `[… document: 'NAME'. It is saved at: PATH. …]` / `… The file is also saved at: PATH]`.
    Document,
    /// `[User sent an image: PATH]` and its audio / video / file siblings.
    Plain(Option<MessageFileKind>),
    /// `[The user sent a voice message: PATH (duration: 0:12)]`.
    Voice,
}

const NOTES: &[(&str, Note)] = &[
    ("[The user sent a document: '", Note::Document),
    ("[The user sent a text document: '", Note::Document),
    ("[User sent an image: ", Note::Plain(Some(MessageFileKind::Image))),
    ("[User sent audio: ", Note::Plain(Some(MessageFileKind::Audio))),
    ("[User sent a video: ", Note::Plain(Some(MessageFileKind::Video))),
    ("[User sent a file: ", Note::Plain(None)),
    ("[The user sent a voice message: ", Note::Voice),
];

/// The note starting at `rest` (which starts with `prefix`): the file and the note's length.
fn read_note(rest: &str, prefix: &str, note: &Note) -> Option<(MessageFile, usize)> {
    let body = &rest[prefix.len()..];
    let close = body.find(']')?;
    let inside = &body[..close];
    let len = prefix.len() + close + 1;
    let found = match note {
        Note::Document => {
            let (name, after) = inside.split_once("'. ")?;
            let at = after.find("saved at: ")? + "saved at: ".len();
            let path = &after[at..];
            let path = path.find(". ").map_or(path, |end| &path[..end]).trim_end_matches('.');
            file(path, Some(name), None)
        }
        Note::Plain(kind) => file(inside, None, *kind),
        Note::Voice => file(inside.split(" (duration:").next().unwrap_or(inside), None, Some(MessageFileKind::Audio)),
    };
    (classify_message_file_path_str(&found.path) != MessageFileReference::Unsafe).then_some((found, len))
}

/// The gateway's file notes out of a user turn from a messaging platform; the rest stays.
#[uniffi::export]
pub fn user_message_files(text: String) -> MessageFiles {
    if !text.contains("sent a") && !text.contains("sent an") && !text.contains("sent audio") {
        return MessageFiles { text, files: Vec::new() };
    }
    let mut files = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(found) = text[i..].find('[') {
        let at = i + found;
        out.push_str(&text[i..at]);
        let rest = &text[at..];
        let note = NOTES.iter().find(|(prefix, _)| rest.starts_with(prefix)).and_then(|(prefix, note)| read_note(rest, prefix, note));
        match note {
            Some((file, len)) => {
                files.push(file);
                i = at + len;
            }
            None => {
                out.push('[');
                i = at + 1;
            }
        }
    }
    out.push_str(&text[i..]);
    if files.is_empty() {
        return MessageFiles { text, files };
    }
    MessageFiles { text: tidy(&out), files }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(m: &MessageFiles) -> Vec<(&str, &str, MessageFileKind)> {
        m.files.iter().map(|f| (f.path.as_str(), f.name.as_str(), f.kind)).collect()
    }

    #[test]
    fn a_reply_loses_its_media_lines_and_keeps_names_inside_sentences() {
        let reply = "Here is the study.\n\nMEDIA:/home/a/.hermes/plans/study.md\n\nAnd a chart: `MEDIA:/srv/out/chart.png`. Done.\n\
                     ```\nMEDIA:/in/code.png\n```\nMEDIA:\"/home/a/My Report.pdf\"\nMEDIA:/home/a/.hermes/plans/study.md";
        let m = assistant_message_files(reply.into());
        assert_eq!(m.text, "Here is the study.\n\nAnd a chart: chart.png. Done.\n```\nMEDIA:/in/code.png\n```");
        assert_eq!(paths(&m), vec![
            ("/home/a/.hermes/plans/study.md", "study.md", MessageFileKind::Document),
            ("/srv/out/chart.png", "chart.png", MessageFileKind::Image),
            ("/home/a/My Report.pdf", "My Report.pdf", MessageFileKind::Document),
        ]);
        let plain = assistant_message_files("No files here: MEDIA is a word.".into());
        assert_eq!((plain.text.as_str(), plain.files.len()), ("No files here: MEDIA is a word.", 0));
    }

    #[test]
    fn a_users_file_notes_become_files_and_their_words_stay() {
        let turn = "[The user sent a document: 'Verify_account.eml'. It is saved at: /home/a/.hermes/cache/documents/native-inputs/bd56.eml. \
                    Its text is not inlined here (it's a binary format such as PDF or DOCX). To read it, extract the text.]\n\nWhat is this?";
        let m = user_message_files(turn.into());
        assert_eq!(m.text, "What is this?");
        assert_eq!(paths(&m), vec![("/home/a/.hermes/cache/documents/native-inputs/bd56.eml", "Verify_account.eml", MessageFileKind::Document)]);

        let inlined = "[The user sent a text document: 'notes.txt'. Its content has been included below. The file is also saved at: /c/notes.txt]\n\nhello";
        assert_eq!(paths(&user_message_files(inlined.into())), vec![("/c/notes.txt", "notes.txt", MessageFileKind::Document)]);

        let media = "[User sent an image: /c/img/photo_1.jpg]\n[The user sent a voice message: /c/audio/v.ogg (duration: 0:12)]";
        let m = user_message_files(media.into());
        assert_eq!(m.text, "");
        assert_eq!(paths(&m), vec![("/c/img/photo_1.jpg", "photo_1.jpg", MessageFileKind::Image), ("/c/audio/v.ogg", "v.ogg", MessageFileKind::Audio)]);

        let untouched = "I [User sent] nothing, see [link](x)";
        assert_eq!(user_message_files(untouched.into()).text, untouched);
    }

    #[test]
    fn classifies_gateway_paths_external_urls_and_rejects_unsafe_references() {
        assert_eq!(classify_message_file_path("/home/a/.hermes/plans/study.md".into()), MessageFileReference::GatewayAbsolute);
        assert_eq!(classify_message_file_path("/home/a/2026-12-04T09:30:00.png".into()), MessageFileReference::GatewayAbsolute);
        assert_eq!(classify_message_file_path("out/chart.png".into()), MessageFileReference::GatewayRelative);
        assert_eq!(classify_message_file_path("./out/12:30.png".into()), MessageFileReference::GatewayRelative);
        assert_eq!(classify_message_file_path("./~draft.png".into()), MessageFileReference::GatewayRelative);
        assert_eq!(classify_message_file_path("https://example.com/a/cat.jpg?size=large".into()), MessageFileReference::ExternalUrl);
        assert_eq!(classify_message_file_path("HTTP://EXAMPLE.COM/pic.png".into()), MessageFileReference::ExternalUrl);

        for bad in [
            "file:///etc/passwd",
            "FILE:///Users/victim/.ssh/id_rsa",
            "file://localhost/etc/passwd",
            "file:/etc/passwd",
            "javascript:alert(1)",
            "data:image/png;base64,AAAA",
            "smb://server/share/a.png",
            "ftp://example.com/a.png",
            "http:///etc/passwd",
            "http:relative/a.png",
            "//evil.com/share/a.png",
            "\\\\evil.com\\share\\a.png",
            "C:\\Windows\\win.ini",
            "/srv/../etc/passwd",
            "../secret.png",
            "/srv/%2e%2e/etc/passwd",
            "/srv/bad\0name.png",
            "~/secret.png",
            "~",
            "~root/.ssh/id_rsa",
            "~alice/notes.txt",
            "~alice",
            "/",
            ".",
            "./",
            "",
        ] {
            assert_eq!(
                classify_message_file_path(bad.into()),
                MessageFileReference::Unsafe,
                "expected Unsafe for {bad:?}"
            );
        }
    }

    #[test]
    fn transcript_parsers_refuse_local_file_uris_and_other_unsafe_schemes() {
        let reply = "MEDIA:file:///Users/victim/.ssh/id_rsa\n\
                     MEDIA:FILE:///etc/passwd\n\
                     MEDIA:javascript:alert(1)\n\
                     MEDIA://evil.com/share/a.png\n\
                     MEDIA:https://example.com/chart.png\n\
                     MEDIA:/srv/out/safe.png";
        let m = assistant_message_files(reply.into());
        assert_eq!(
            paths(&m),
            vec![
                ("https://example.com/chart.png", "chart.png", MessageFileKind::Image),
                ("/srv/out/safe.png", "safe.png", MessageFileKind::Image),
            ]
        );
        assert_eq!(m.files[0].reference(), MessageFileReference::ExternalUrl);
        assert_eq!(m.files[1].reference(), MessageFileReference::GatewayAbsolute);
        assert!(m.text.contains("MEDIA:file:///Users/victim/.ssh/id_rsa"));
        assert!(!m.files.iter().any(|f| f.path.to_ascii_lowercase().starts_with("file:")));

        let user = "[User sent an image: file:///etc/passwd]\n\
                    [The user sent a document: 'k'. It is saved at: file:///Users/victim/.ssh/id_rsa.]\n\
                    [User sent an image: /c/img/ok.png]\n\
                    hello";
        let um = user_message_files(user.into());
        assert_eq!(paths(&um), vec![("/c/img/ok.png", "ok.png", MessageFileKind::Image)]);
        assert!(um.text.contains("[User sent an image: file:///etc/passwd]"));
        assert!(um.text.contains("hello"));
    }
}
