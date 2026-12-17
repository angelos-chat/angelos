//! The code view (roadmap item 12): a file's text as lines of highlighted spans, find in the
//! file, and the diff gutter, for the native viewers of the three apps. Highlighting is
//! tree-sitter's, one grammar per `lang-*` feature; a language without its grammar (feature off,
//! or none exists) goes through the tier-2 line tokenizer (`highlight_syntax`'s rules).
//!
//! Lines are the text split at `\n`, each without a trailing `\r` (`CodeLine::text`); every `line`
//! field is a 0-based index into them. Every `start` / `end` (spans, matches) counts UTF-16 code
//! units from the start of its line: the unit of Kotlin's `String` indices and of Swift's
//! `String.utf16` and `NSRange`. Rust callers turn one into a byte range with
//! `utf16_range_to_bytes`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::atomic::AtomicUsize;
#[cfg(feature = "code-engine")]
use std::sync::{atomic::Ordering, mpsc, Arc};
use std::time::Duration;

use crate::diff::{hunk_starts, parse_unified_diff, DiffLineKind};
use crate::workspace_rail::{
    fallback_line_tokens, SyntaxTokenKind, MAX_HIGHLIGHTED_LINES, MAX_HIGHLIGHTED_LINE_CHARS,
};

/// Lines that end past this many bytes from the start of the text are shown plain. The gateway's
/// preview cap (`FS_TEXT_PREVIEW_MAX_BYTES`), so a whole preview is highlighted.
pub const MAX_HIGHLIGHTED_BYTES: usize = crate::workspace::FS_TEXT_PREVIEW_MAX_BYTES as usize;
/// Highlighting that takes longer is cancelled and the line tokenizer used instead. Measured on a
/// desktop (release build), the worst case the caps allow, 5 000 dense lines (about 450 KiB),
/// takes 0.3 s (TypeScript) to 0.8 s (Swift); a phone may take two or three times that.
pub const HIGHLIGHT_TIMEOUT: Duration = Duration::from_secs(3);
/// `find_in_code` stops after this many matches.
pub const MAX_FIND_MATCHES: usize = 10_000;

/// A language the code view knows. The first group has a tree-sitter grammar (when its `lang-*`
/// feature is on); the second only ever uses the line tokenizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum CodeLanguage {
    Html,
    Css,
    /// JavaScript, JSX included.
    JavaScript,
    TypeScript,
    Tsx,
    Json,
    Python,
    Rust,
    Swift,
    Kotlin,
    /// Shell scripts, and Dockerfiles (their comments, strings and commands read well as Bash).
    Bash,
    Markdown,
    Yaml,
    Toml,
    C,
    Cpp,
    Go,
    Java,
    Ruby,
    Sql,
    Lua,
    GraphQl,
    Ini,
}

/// What a highlighted span is; each app maps these to its palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum CodeTokenKind {
    Plain,
    Keyword,
    Type,
    Function,
    String,
    Comment,
    Number,
    /// Constants, booleans, `null`, escape sequences, labels.
    Constant,
    Operator,
    Punctuation,
    Property,
    Attribute,
    Tag,
    /// `self`, `this`, `super`.
    VariableBuiltin,
    /// Markdown headings.
    Heading,
    /// Markdown `*emphasis*`.
    Emphasis,
    /// Markdown `**strong**`.
    Strong,
    /// Markdown link text and destinations.
    Link,
}

/// A run of one kind: UTF-16 offsets `[start, end)` in its line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct CodeSpan {
    pub start: u32,
    pub end: u32,
    pub kind: CodeTokenKind,
}

/// One line and its spans. The spans tile the line: in order, from 0 to the line's UTF-16
/// length, none empty, no two neighbours of the same kind; an empty line has none.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CodeLine {
    pub text: String,
    pub spans: Vec<CodeSpan>,
}

/// Which highlighter produced a `CodeHighlight`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CodeHighlightEngine {
    TreeSitter,
    /// The line tokenizer: no grammar for the language (or none given), or the parse timed out.
    Fallback,
}

/// `highlight_code`'s result. Lines past `MAX_HIGHLIGHTED_LINES`, past `MAX_HIGHLIGHTED_BYTES`,
/// or longer than `MAX_HIGHLIGHTED_LINE_CHARS` characters are one plain span.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CodeHighlight {
    pub lines: Vec<CodeLine>,
    pub engine: CodeHighlightEngine,
}

/// A find match: UTF-16 offsets `[start, end)` in line `line`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct CodeMatch {
    pub line: u32,
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DiffGutterKind {
    Added,
    Modified,
    /// Lines were removed just above this line (or below it, when it is the last line left).
    Deleted,
}

/// A gutter mark on line `line` of the new file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct DiffGutterMark {
    pub line: u32,
    pub kind: DiffGutterKind,
}

/// The language of the file at `path`: by its name (`Dockerfile`, `Cargo.lock`, `.bashrc`), then
/// its extension, then the gateway's `language` (`FsTextFile::language`). `None`: plain text.
#[uniffi::export]
pub fn detect_code_language(path: String, gateway_language: Option<String>) -> Option<CodeLanguage> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
    language_for_file_name(&name)
        .or_else(|| name.rsplit_once('.').and_then(|(_, extension)| language_named(extension)))
        .or_else(|| gateway_language.as_deref().and_then(language_named))
}

/// Files known by their whole (lower-cased) name.
fn language_for_file_name(name: &str) -> Option<CodeLanguage> {
    use CodeLanguage::*;
    match name {
        "dockerfile" | "containerfile" | "pkgbuild" | ".bashrc" | ".bash_profile" | ".bash_aliases"
        | ".profile" | ".zshrc" | ".zprofile" | ".zshenv" | ".envrc" | ".env" => Some(Bash),
        "cargo.lock" | "poetry.lock" | "uv.lock" | "pipfile" => Some(Toml),
        "gemfile" | "rakefile" | "podfile" => Some(Ruby),
        _ if name.starts_with("dockerfile.") || name.starts_with(".env.") => Some(Bash),
        _ => None,
    }
}

/// A language by a file extension, a gateway `language` (`_FS_PREVIEW_LANGUAGE_BY_EXT` in the
/// gateway's `files.py`) or the name an injection gives (a Markdown fence's info string).
fn language_named(name: &str) -> Option<CodeLanguage> {
    use CodeLanguage::*;
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "html" | "htm" | "xhtml" => Html,
        "css" => Css,
        "javascript" | "js" | "jsx" | "mjs" | "cjs" => JavaScript,
        "typescript" | "ts" | "mts" | "cts" => TypeScript,
        "tsx" => Tsx,
        "json" | "jsonc" | "geojson" | "webmanifest" => Json,
        "python" | "py" | "pyi" | "pyw" | "python3" => Python,
        "rust" | "rs" => Rust,
        "swift" => Swift,
        "kotlin" | "kt" | "kts" => Kotlin,
        "bash" | "sh" | "shell" | "zsh" | "dockerfile" => Bash,
        "markdown" | "md" => Markdown,
        "yaml" | "yml" => Yaml,
        "toml" => Toml,
        "c" | "h" => C,
        "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => Cpp,
        "go" | "golang" => Go,
        "java" => Java,
        "ruby" | "rb" => Ruby,
        "sql" => Sql,
        "lua" => Lua,
        "graphql" | "gql" => GraphQl,
        "ini" | "conf" | "cfg" => Ini,
        _ => return None,
    })
}

/// The language's name for the viewer's bar, e.g. `TypeScript`, `C++`.
#[uniffi::export]
pub fn code_language_label(language: CodeLanguage) -> String {
    use CodeLanguage::*;
    match language {
        Html => "HTML",
        Css => "CSS",
        JavaScript => "JavaScript",
        TypeScript => "TypeScript",
        Tsx => "TSX",
        Json => "JSON",
        Python => "Python",
        Rust => "Rust",
        Swift => "Swift",
        Kotlin => "Kotlin",
        Bash => "Bash",
        Markdown => "Markdown",
        Yaml => "YAML",
        Toml => "TOML",
        C => "C",
        Cpp => "C++",
        Go => "Go",
        Java => "Java",
        Ruby => "Ruby",
        Sql => "SQL",
        Lua => "Lua",
        GraphQl => "GraphQL",
        Ini => "INI",
    }
    .into()
}

/// `highlight_syntax`'s name for the language (the gateway's).
fn tokenizer_language(language: CodeLanguage) -> &'static str {
    use CodeLanguage::*;
    match language {
        Html => "html",
        Css => "css",
        JavaScript => "javascript",
        TypeScript => "typescript",
        Tsx => "tsx",
        Json => "json",
        Python => "python",
        Rust => "rust",
        Swift => "swift",
        Kotlin => "kotlin",
        Bash => "shell",
        Markdown => "markdown",
        Yaml => "yaml",
        Toml => "toml",
        C => "c",
        Cpp => "cpp",
        Go => "go",
        Java => "java",
        Ruby => "ruby",
        Sql => "sql",
        Lua => "lua",
        GraphQl => "graphql",
        Ini => "ini",
    }
}

/// `text` as highlighted lines. `None` (plain text): every line one plain span. Never blocks for
/// long: the work is capped (see `CodeHighlight`) and a parse is cancelled after
/// `HIGHLIGHT_TIMEOUT`. Call it off the main thread all the same.
#[uniffi::export]
pub fn highlight_code(text: String, language: Option<CodeLanguage>) -> CodeHighlight {
    highlight(&text, language, None)
}

/// A line's bytes in the text: `start..end` without its `\n` (or `\r\n`); `next` starts the next.
#[derive(Debug, Clone, Copy)]
struct LineBytes {
    start: usize,
    end: usize,
    next: usize,
}

fn line_bytes(text: &str) -> Vec<LineBytes> {
    let mut lines = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        let content = line.strip_suffix('\r').unwrap_or(line);
        lines.push(LineBytes { start, end: start + content.len(), next: (start + line.len() + 1).min(text.len()) });
        start += line.len() + 1;
    }
    lines
}

/// A highlighted run of the text: bytes `start..end` and their kind.
type Run = (usize, usize, CodeTokenKind);

/// `highlight_code` with a cancellation flag of the caller's in place of the timeout.
fn highlight(text: &str, language: Option<CodeLanguage>, cancelled: Option<&AtomicUsize>) -> CodeHighlight {
    let lines = line_bytes(text);
    // The first lines, up to the line cap, that end within the byte cap; only they are parsed.
    let highlighted = lines
        .iter()
        .take(MAX_HIGHLIGHTED_LINES)
        .take_while(|line| line.next <= MAX_HIGHLIGHTED_BYTES)
        .count();
    let source = &text[..highlighted.checked_sub(1).map_or(0, |last| lines[last].next)];
    let plain: Vec<bool> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            index >= highlighted
                || (line.end - line.start > MAX_HIGHLIGHTED_LINE_CHARS
                    && text[line.start..line.end].chars().count() > MAX_HIGHLIGHTED_LINE_CHARS)
        })
        .collect();
    let mut out: Vec<CodeLine> = lines
        .iter()
        .map(|line| CodeLine { text: text[line.start..line.end].to_owned(), spans: Vec::new() })
        .collect();
    let engine = match tree_sitter_runs(source, language, cancelled) {
        Some(runs) => {
            spread_runs(text, &lines, &plain, runs, &mut out);
            CodeHighlightEngine::TreeSitter
        }
        None => {
            if let Some(language) = language {
                for (line, _) in out.iter_mut().zip(&plain).filter(|(_, plain)| !**plain) {
                    let mut at = 0;
                    for token in fallback_line_tokens(&line.text, tokenizer_language(language)) {
                        let end = at + token.text.encode_utf16().count() as u32;
                        push_span(&mut line.spans, at, end, token_kind(token.kind));
                        at = end;
                    }
                }
            }
            CodeHighlightEngine::Fallback
        }
    };
    out.iter_mut().for_each(tile);
    CodeHighlight { lines: out, engine }
}

fn token_kind(kind: SyntaxTokenKind) -> CodeTokenKind {
    match kind {
        SyntaxTokenKind::Plain => CodeTokenKind::Plain,
        SyntaxTokenKind::Keyword => CodeTokenKind::Keyword,
        SyntaxTokenKind::String => CodeTokenKind::String,
        SyntaxTokenKind::Comment => CodeTokenKind::Comment,
        SyntaxTokenKind::Number => CodeTokenKind::Number,
    }
}

/// The tree-sitter runs of `source`, or `None`: no grammar for the language, or the parse was
/// cancelled (by `cancelled`, else after `HIGHLIGHT_TIMEOUT`). A panic in the highlighter is a
/// `None` too: `highlight_code` cannot fail, and an app would crash on it.
#[cfg(feature = "code-engine")]
fn tree_sitter_runs(source: &str, language: Option<CodeLanguage>, cancelled: Option<&AtomicUsize>) -> Option<Vec<Run>> {
    let grammar = engine::grammar_for(language?)?;
    std::panic::catch_unwind(|| {
        let config = engine::config(grammar)?;
        match cancelled {
            Some(flag) => engine::runs(config, source, flag),
            None => {
                let flag = Arc::new(AtomicUsize::new(0));
                let _watchdog = Watchdog::start(&flag, HIGHLIGHT_TIMEOUT);
                engine::runs(config, source, &flag)
            }
        }
    })
    .ok()
    .flatten()
}

#[cfg(not(feature = "code-engine"))]
fn tree_sitter_runs(_: &str, _: Option<CodeLanguage>, _: Option<&AtomicUsize>) -> Option<Vec<Run>> {
    None
}

/// Splits `runs` (in order, as the highlighter emits them) at line breaks into the lines' spans,
/// leaving out the lines marked `plain`.
fn spread_runs(text: &str, lines: &[LineBytes], plain: &[bool], runs: Vec<Run>, out: &mut [CodeLine]) {
    let mut index = 0;
    let mut cursor = Utf16Cursor::new(lines[0].start);
    for (mut start, end, kind) in runs {
        while start < end {
            while index + 1 < lines.len() && lines[index].next <= start {
                index += 1;
                cursor = Utf16Cursor::new(lines[index].start);
            }
            let line = lines[index];
            let piece_end = end.min(line.next);
            let (from, to) = (start.clamp(line.start, line.end), piece_end.clamp(line.start, line.end));
            if from < to && !plain[index] {
                let (from, to) = (cursor.offset(text, from), cursor.offset(text, to));
                push_span(&mut out[index].spans, from, to, kind);
            }
            if piece_end <= start {
                break;
            }
            start = piece_end;
        }
    }
}

/// Walks one line, turning byte offsets of the text into UTF-16 offsets in the line.
struct Utf16Cursor {
    line_start: usize,
    byte: usize,
    utf16: u32,
}

impl Utf16Cursor {
    fn new(line_start: usize) -> Self {
        Self { line_start, byte: line_start, utf16: 0 }
    }

    /// The UTF-16 offset of byte `to` (moved to the next character boundary).
    fn offset(&mut self, text: &str, mut to: usize) -> u32 {
        while !text.is_char_boundary(to) {
            to += 1;
        }
        if to < self.byte {
            *self = Self::new(self.line_start);
        }
        self.utf16 += text[self.byte..to].encode_utf16().count() as u32;
        self.byte = to;
        self.utf16
    }
}

fn push_span(spans: &mut Vec<CodeSpan>, start: u32, end: u32, kind: CodeTokenKind) {
    match spans.last_mut() {
        Some(last) if last.kind == kind && last.end == start => last.end = end,
        _ => spans.push(CodeSpan { start, end, kind }),
    }
}

/// Makes a line's spans tile it: gaps plain, empty spans gone, equal neighbours merged.
fn tile(line: &mut CodeLine) {
    let len = line.text.encode_utf16().count() as u32;
    let mut tiled = Vec::with_capacity(line.spans.len() + 1);
    let mut at = 0;
    for span in std::mem::take(&mut line.spans) {
        let (start, end) = (span.start.max(at), span.end.min(len));
        if start >= end {
            continue;
        }
        if start > at {
            push_span(&mut tiled, at, start, CodeTokenKind::Plain);
        }
        push_span(&mut tiled, start, end, span.kind);
        at = end;
    }
    if at < len {
        push_span(&mut tiled, at, len, CodeTokenKind::Plain);
    }
    line.spans = tiled;
}

/// Every occurrence of `query` in `text`, line by line, left to right, not overlapping; at most
/// `MAX_FIND_MATCHES`. Without `case_sensitive`, letters match whatever their case. An empty
/// query, or one with a line break, matches nothing.
#[uniffi::export]
pub fn find_in_code(text: String, query: String, case_sensitive: bool) -> Vec<CodeMatch> {
    let mut matches = Vec::new();
    if query.is_empty() || query.contains('\n') {
        return matches;
    }
    let query = if case_sensitive { query } else { fold_case(&query) };
    for (index, line) in text.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let haystack = if case_sensitive { Cow::Borrowed(line) } else { Cow::Owned(fold_case(line)) };
        let mut walk = FoldedWalk { folded: haystack.chars(), original: line.chars(), byte: 0, utf16: 0 };
        for (at, found) in haystack.match_indices(query.as_str()) {
            let start = walk.to(at);
            let end = walk.to(at + found.len());
            matches.push(CodeMatch { line: index as u32, start, end });
            if matches.len() == MAX_FIND_MATCHES {
                return matches;
            }
        }
    }
    matches
}

/// Lower case, one character for one (a character whose lower case is several stays as it is), so
/// the folded text's characters line up with the original's.
fn fold_case(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii() {
                return c.to_ascii_lowercase();
            }
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(l), None) => l,
                _ => c,
            }
        })
        .collect()
}

/// Walks a folded line and its original together: a byte offset in the first becomes a UTF-16
/// offset in the second.
struct FoldedWalk<'a> {
    folded: std::str::Chars<'a>,
    original: std::str::Chars<'a>,
    byte: usize,
    utf16: u32,
}

impl FoldedWalk<'_> {
    fn to(&mut self, folded_byte: usize) -> u32 {
        while self.byte < folded_byte {
            let (Some(folded), Some(original)) = (self.folded.next(), self.original.next()) else {
                break;
            };
            self.byte += folded.len_utf8();
            self.utf16 += original.len_utf16() as u32;
        }
        self.utf16
    }
}

/// The gutter of a file from its unified diff (`git_review_diff`, one file; a second file's
/// hunks are ignored), by new-file line: added lines; changed lines (the first added lines of a
/// block that also removes, as many as it removes); and a removal with nothing added, marked on
/// the line after it, or on the line before when it removed the end of the file.
#[uniffi::export]
pub fn diff_gutter_marks(unified_diff: String) -> Vec<DiffGutterMark> {
    let mut gutter = Gutter::default();
    let mut files = 0;
    for line in parse_unified_diff(unified_diff) {
        match line.kind {
            DiffLineKind::File => {
                files += 1;
                if files > 1 {
                    break;
                }
            }
            DiffLineKind::Hunk => {
                gutter.flush(None);
                gutter.hunk_start = hunk_starts(&line.text).map(|(_, new)| new);
                gutter.previous = None;
            }
            DiffLineKind::Context => {
                gutter.flush(line.new_line);
                gutter.previous = line.new_line;
            }
            DiffLineKind::Removed => {
                if !gutter.added.is_empty() {
                    gutter.flush(None);
                }
                gutter.removed += 1;
            }
            DiffLineKind::Added => {
                gutter.added.extend(line.new_line);
                gutter.previous = line.new_line.or(gutter.previous);
            }
            DiffLineKind::Meta => {}
        }
    }
    gutter.flush(None);
    gutter.marks.into_iter().map(|(line, kind)| DiffGutterMark { line, kind }).collect()
}

/// `diff_gutter_marks`'s state: the change block being read (removed lines, then added ones), and
/// the 1-based new-file lines around it.
#[derive(Default)]
struct Gutter {
    removed: usize,
    added: Vec<u32>,
    /// The last new-file line of the hunk so far.
    previous: Option<u32>,
    /// The hunk header's new start: with an empty new range, the line before the hunk.
    hunk_start: Option<u32>,
    marks: BTreeMap<u32, DiffGutterKind>,
}

impl Gutter {
    /// Ends the change block; `next` is the new-file line after it, when the hunk goes on.
    fn flush(&mut self, next: Option<u32>) {
        let (removed, added) = (std::mem::take(&mut self.removed), std::mem::take(&mut self.added));
        if added.is_empty() {
            if removed > 0 {
                let line = next.or(self.previous).or(self.hunk_start).unwrap_or(0);
                self.mark(line, DiffGutterKind::Deleted);
            }
            return;
        }
        for (i, line) in added.into_iter().enumerate() {
            self.mark(line, if i < removed { DiffGutterKind::Modified } else { DiffGutterKind::Added });
        }
    }

    /// Marks 1-based `line`; an added or changed line keeps its mark over a removal's.
    fn mark(&mut self, line: u32, kind: DiffGutterKind) {
        let mark = self.marks.entry(line.saturating_sub(1)).or_insert(kind);
        if *mark == DiffGutterKind::Deleted {
            *mark = kind;
        }
    }
}

/// The byte range in `line` of the UTF-16 range `[start, end)` (a span's or a match's). Offsets
/// past the end, or inside a character, move to the next character boundary.
pub fn utf16_range_to_bytes(line: &str, start: u32, end: u32) -> Range<usize> {
    let byte_at = |target: u32| {
        let mut utf16 = 0;
        for (byte, c) in line.char_indices() {
            if utf16 >= target {
                return byte;
            }
            utf16 += c.len_utf16() as u32;
        }
        line.len()
    };
    let (start, end) = (byte_at(start), byte_at(end));
    start..end.max(start)
}

/// Raises a cancellation flag once its timeout passes, unless dropped first.
#[cfg(feature = "code-engine")]
struct Watchdog {
    /// Dropping it wakes the thread, which then leaves the flag alone.
    _done: Option<mpsc::Sender<()>>,
}

#[cfg(feature = "code-engine")]
impl Watchdog {
    fn start(flag: &Arc<AtomicUsize>, timeout: Duration) -> Self {
        let (done, wait) = mpsc::channel::<()>();
        let flag = Arc::clone(flag);
        let spawned = std::thread::Builder::new().name("code-view-deadline".into()).spawn(move || {
            if let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(timeout) {
                flag.store(1, Ordering::SeqCst);
            }
        });
        // Without a thread the parse runs to its end, which the line and byte caps bound.
        Self { _done: spawned.ok().map(|_| done) }
    }
}

#[cfg(feature = "code-engine")]
mod engine {
    use std::borrow::Cow;
    use std::sync::atomic::AtomicUsize;
    use std::sync::OnceLock;

    use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

    use super::{CodeLanguage, CodeTokenKind, Run};

    /// The capture names the queries use, and their kinds. tree-sitter-highlight gives a capture
    /// the name here with the most of its dot-separated parts (`function.method.builtin` →
    /// `function`), the first one on a tie; a capture matching none (`variable`,
    /// `variable.parameter`) adds no highlight.
    const NAMES: &[(&str, CodeTokenKind)] = &[
        // First, so `keyword.function`, `keyword.operator`, `keyword.type` (Swift) are keywords.
        ("keyword", CodeTokenKind::Keyword),
        ("attribute", CodeTokenKind::Attribute),
        ("boolean", CodeTokenKind::Constant),
        ("character.special", CodeTokenKind::Constant),
        ("comment", CodeTokenKind::Comment),
        ("constant", CodeTokenKind::Constant),
        ("constructor", CodeTokenKind::Type),
        // Code inside a string (template substitutions, f-string fields): plain, not the colour
        // of the string around it.
        ("embedded", CodeTokenKind::Plain),
        ("escape", CodeTokenKind::Constant),
        ("function", CodeTokenKind::Function),
        ("label", CodeTokenKind::Constant),
        ("number", CodeTokenKind::Number),
        ("operator", CodeTokenKind::Operator),
        ("property", CodeTokenKind::Property),
        ("punctuation", CodeTokenKind::Punctuation),
        ("string", CodeTokenKind::String),
        ("string.escape", CodeTokenKind::Constant),
        // JSON keys.
        ("string.special.key", CodeTokenKind::Property),
        ("tag", CodeTokenKind::Tag),
        ("text.emphasis", CodeTokenKind::Emphasis),
        ("text.literal", CodeTokenKind::String),
        ("text.reference", CodeTokenKind::Link),
        ("text.strong", CodeTokenKind::Strong),
        ("text.title", CodeTokenKind::Heading),
        ("text.uri", CodeTokenKind::Link),
        ("type", CodeTokenKind::Type),
        ("variable.builtin", CodeTokenKind::VariableBuiltin),
        ("variable.member", CodeTokenKind::Property),
    ];

    /// A grammar and its queries; `MarkdownInline` is only reached through Markdown's injections.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Grammar {
        Html,
        Css,
        JavaScript,
        TypeScript,
        Tsx,
        Json,
        Python,
        Rust,
        Swift,
        Kotlin,
        Bash,
        Markdown,
        MarkdownInline,
        Yaml,
        Toml,
    }

    /// Every grammar, in declaration order (`config` indexes by it).
    pub(super) const ALL: [Grammar; 15] = [
        Grammar::Html,
        Grammar::Css,
        Grammar::JavaScript,
        Grammar::TypeScript,
        Grammar::Tsx,
        Grammar::Json,
        Grammar::Python,
        Grammar::Rust,
        Grammar::Swift,
        Grammar::Kotlin,
        Grammar::Bash,
        Grammar::Markdown,
        Grammar::MarkdownInline,
        Grammar::Yaml,
        Grammar::Toml,
    ];

    impl Grammar {
        /// Whether its feature is on.
        #[cfg(test)]
        pub(super) fn enabled(self) -> bool {
            match self {
                Grammar::Html => cfg!(feature = "lang-html"),
                Grammar::Css => cfg!(feature = "lang-css"),
                Grammar::JavaScript => cfg!(feature = "lang-javascript"),
                Grammar::TypeScript | Grammar::Tsx => cfg!(feature = "lang-typescript"),
                Grammar::Json => cfg!(feature = "lang-json"),
                Grammar::Python => cfg!(feature = "lang-python"),
                Grammar::Rust => cfg!(feature = "lang-rust"),
                Grammar::Swift => cfg!(feature = "lang-swift"),
                Grammar::Kotlin => cfg!(feature = "lang-kotlin"),
                Grammar::Bash => cfg!(feature = "lang-bash"),
                Grammar::Markdown | Grammar::MarkdownInline => cfg!(feature = "lang-markdown"),
                Grammar::Yaml => cfg!(feature = "lang-yaml"),
                Grammar::Toml => cfg!(feature = "lang-toml"),
            }
        }
    }

    pub(super) fn grammar_for(language: CodeLanguage) -> Option<Grammar> {
        use CodeLanguage as L;
        Some(match language {
            L::Html => Grammar::Html,
            L::Css => Grammar::Css,
            L::JavaScript => Grammar::JavaScript,
            L::TypeScript => Grammar::TypeScript,
            L::Tsx => Grammar::Tsx,
            L::Json => Grammar::Json,
            L::Python => Grammar::Python,
            L::Rust => Grammar::Rust,
            L::Swift => Grammar::Swift,
            L::Kotlin => Grammar::Kotlin,
            L::Bash => Grammar::Bash,
            L::Markdown => Grammar::Markdown,
            L::Yaml => Grammar::Yaml,
            L::Toml => Grammar::Toml,
            L::C | L::Cpp | L::Go | L::Java | L::Ruby | L::Sql | L::Lua | L::GraphQl | L::Ini => return None,
        })
    }

    /// The grammar an injection names (`<script>` → `javascript`, a fence's `rust`). Generic in
    /// its lifetime for `Highlighter::highlight`, which would otherwise borrow for `'static`.
    fn injected<'a>(name: &str) -> Option<&'a HighlightConfiguration> {
        let grammar = match name {
            "markdown_inline" => Grammar::MarkdownInline,
            _ => grammar_for(super::language_named(name)?)?,
        };
        config(grammar)
    }

    /// The grammar's highlight configuration, built once; `None` when its feature is off.
    pub(super) fn config(grammar: Grammar) -> Option<&'static HighlightConfiguration> {
        static CONFIGS: [OnceLock<Option<HighlightConfiguration>>; ALL.len()] = [const { OnceLock::new() }; ALL.len()];
        CONFIGS[grammar as usize].get_or_init(|| build(grammar)).as_ref()
    }

    /// `query` with each `(from, to)` replaced. A `from` that is no longer there (the crate's
    /// query changed) fails the tests; a release build then keeps the query as it is. (Unused
    /// when no grammar it patches is on.)
    #[allow(dead_code)]
    fn patched(query: &str, patches: &[(&str, &str)]) -> String {
        patches.iter().fold(query.to_owned(), |query, (from, to)| {
            debug_assert!(query.contains(from), "query patch no longer applies: {from:?}");
            query.replace(from, to)
        })
    }

    // With no `lang-*` feature on, every grammar takes the last arm and the rest is unreachable.
    #[allow(unreachable_code)]
    fn build(grammar: Grammar) -> Option<HighlightConfiguration> {
        let (language, highlights, injections): (tree_sitter::Language, Cow<'static, str>, Cow<'static, str>) = match grammar {
            #[cfg(feature = "lang-html")]
            Grammar::Html => (
                tree_sitter_html::LANGUAGE.into(),
                tree_sitter_html::HIGHLIGHTS_QUERY.into(),
                tree_sitter_html::INJECTIONS_QUERY.into(),
            ),
            #[cfg(feature = "lang-css")]
            Grammar::Css => (tree_sitter_css::LANGUAGE.into(), tree_sitter_css::HIGHLIGHTS_QUERY.into(), "".into()),
            #[cfg(feature = "lang-javascript")]
            Grammar::JavaScript => (
                tree_sitter_javascript::LANGUAGE.into(),
                [tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY].join("\n").into(),
                tree_sitter_javascript::INJECTIONS_QUERY.into(),
            ),
            // TypeScript's query extends JavaScript's; the later patterns win.
            #[cfg(feature = "lang-typescript")]
            Grammar::TypeScript => (
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                [tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_typescript::HIGHLIGHTS_QUERY].join("\n").into(),
                tree_sitter_javascript::INJECTIONS_QUERY.into(),
            ),
            #[cfg(feature = "lang-typescript")]
            Grammar::Tsx => (
                tree_sitter_typescript::LANGUAGE_TSX.into(),
                [
                    tree_sitter_javascript::HIGHLIGHT_QUERY,
                    tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                    tree_sitter_typescript::HIGHLIGHTS_QUERY,
                ]
                .join("\n")
                .into(),
                tree_sitter_javascript::INJECTIONS_QUERY.into(),
            ),
            // The key pattern comes before `(string) @string` in the crate's query, so the later
            // one would win and keys would be strings; repeated at the end, it wins.
            #[cfg(feature = "lang-json")]
            Grammar::Json => (
                tree_sitter_json::LANGUAGE.into(),
                [tree_sitter_json::HIGHLIGHTS_QUERY, "(pair key: (_) @string.special.key)"].join("\n").into(),
                "".into(),
            ),
            #[cfg(feature = "lang-python")]
            Grammar::Python => (tree_sitter_python::LANGUAGE.into(), tree_sitter_python::HIGHLIGHTS_QUERY.into(), "".into()),
            #[cfg(feature = "lang-rust")]
            Grammar::Rust => (
                tree_sitter_rust::LANGUAGE.into(),
                tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
                tree_sitter_rust::INJECTIONS_QUERY.into(),
            ),
            // Its injections name only regex and comment grammars, which are not here. `@spell`
            // (Neovim's, on comments) is dropped: as the comment pattern's last capture it would
            // replace `@comment` with nothing.
            #[cfg(feature = "lang-swift")]
            Grammar::Swift => (
                tree_sitter_swift::LANGUAGE.into(),
                patched(tree_sitter_swift::HIGHLIGHTS_QUERY, &[("@spell", "")]).into(),
                "".into(),
            ),
            #[cfg(feature = "lang-kotlin")]
            Grammar::Kotlin => (
                tree_sitter_kotlin_ng::LANGUAGE.into(),
                include_str!("../queries/kotlin/highlights.scm").into(),
                "".into(),
            ),
            #[cfg(feature = "lang-bash")]
            Grammar::Bash => (tree_sitter_bash::LANGUAGE.into(), tree_sitter_bash::HIGHLIGHT_QUERY.into(), "".into()),
            // tree-sitter-highlight starts an injected highlight before the enclosing layer's one
            // when both start at the same byte, which breaks their nesting; so no highlight here
            // starts where injected text does. A heading is highlighted from its `#`, not from its
            // (injected) text; a fence's code is not `@none` (nor, under a language, a literal),
            // only code without a language is. And an injection leaves out its node's children
            // unless told otherwise: an `inline` node's children are its `*` and `` ` ``
            // delimiters, a fence's code's are its brackets, and without them the injected
            // grammar finds no emphasis, no code, no calls.
            #[cfg(feature = "lang-markdown")]
            Grammar::Markdown => (
                tree_sitter_md::LANGUAGE.into(),
                patched(
                    tree_sitter_md::HIGHLIGHT_QUERY_BLOCK,
                    &[
                        ("(atx_heading\n  (inline) @text.title)", "(atx_heading) @text.title"),
                        ("  (fenced_code_block)\n] @text.literal", "  (info_string)\n] @text.literal\n\n(fenced_code_block !info_string (code_fence_content) @text.literal)"),
                        ("(code_fence_content) @none", ""),
                    ],
                )
                .into(),
                patched(
                    tree_sitter_md::INJECTION_QUERY_BLOCK,
                    &[
                        (
                            "(code_fence_content) @injection.content)",
                            "(code_fence_content) @injection.content\n  (#set! injection.include-children))",
                        ),
                        (
                            "(#set! injection.language \"markdown_inline\"))",
                            "(#set! injection.language \"markdown_inline\")\n  (#set! injection.include-children))",
                        ),
                    ],
                )
                .into(),
            ),
            #[cfg(feature = "lang-markdown")]
            Grammar::MarkdownInline => (
                tree_sitter_md::INLINE_LANGUAGE.into(),
                tree_sitter_md::HIGHLIGHT_QUERY_INLINE.into(),
                tree_sitter_md::INJECTION_QUERY_INLINE.into(),
            ),
            #[cfg(feature = "lang-yaml")]
            Grammar::Yaml => (tree_sitter_yaml::LANGUAGE.into(), tree_sitter_yaml::HIGHLIGHTS_QUERY.into(), "".into()),
            // The crate's query captures a whole `key = value` pair as `@property`, which leaves the
            // key `@type`, as table names are. Here the key is the property.
            #[cfg(feature = "lang-toml")]
            Grammar::Toml => (
                tree_sitter_toml_ng::LANGUAGE.into(),
                patched(tree_sitter_toml_ng::HIGHLIGHTS_QUERY, &[("(pair\n  (bare_key)) @property", "(pair\n  (bare_key) @property)")]).into(),
                "".into(),
            ),
            #[allow(unreachable_patterns)]
            _ => return None,
        };
        let mut config = HighlightConfiguration::new(language, format!("{grammar:?}"), &highlights, &injections, "").ok()?;
        config.configure(&NAMES.iter().map(|(name, _)| *name).collect::<Vec<_>>());
        Some(config)
    }

    /// `source`'s highlighted runs, or `None` once `cancelled` is raised.
    pub(super) fn runs(root: &'static HighlightConfiguration, source: &str, cancelled: &AtomicUsize) -> Option<Vec<Run>> {
        let mut highlighter = Highlighter::new();
        let events = highlighter.highlight(root, source.as_bytes(), None, Some(cancelled), injected).ok()?;
        let mut kinds: Vec<CodeTokenKind> = Vec::new();
        let mut runs: Vec<Run> = Vec::new();
        for event in events {
            match event.ok()? {
                HighlightEvent::HighlightStart(highlight) => kinds.push(NAMES[highlight.0].1),
                HighlightEvent::HighlightEnd => {
                    kinds.pop();
                }
                HighlightEvent::Source { start, end } => {
                    let kind = kinds.last().copied().unwrap_or(CodeTokenKind::Plain);
                    match runs.last_mut() {
                        Some(last) if last.2 == kind && last.1 == start => last.1 = end,
                        _ => runs.push((start, end, kind)),
                    }
                }
            }
        }
        Some(runs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CodeTokenKind::*;

    fn utf16_len(s: &str) -> u32 {
        s.encode_utf16().count() as u32
    }

    /// Spans tile each line: contiguous from 0 to its UTF-16 length, none empty, neighbours of
    /// different kinds.
    fn assert_tiled(h: &CodeHighlight) {
        for (i, line) in h.lines.iter().enumerate() {
            let mut at = 0;
            for (j, span) in line.spans.iter().enumerate() {
                assert_eq!(span.start, at, "line {i}: gap or overlap before span {j}: {:?}", line.spans);
                assert!(span.end > span.start, "line {i}: empty span {j}: {:?}", line.spans);
                if j > 0 {
                    assert_ne!(line.spans[j - 1].kind, span.kind, "line {i}: unmerged spans: {:?}", line.spans);
                }
                at = span.end;
            }
            assert_eq!(at, utf16_len(&line.text), "line {i} not covered: {:?} {:?}", line.text, line.spans);
        }
    }

    fn highlighted(text: &str, language: CodeLanguage) -> CodeHighlight {
        let h = highlight_code(text.into(), Some(language));
        assert_tiled(&h);
        h
    }

    /// The kind of the first `needle` on `line`, which a single span must cover.
    fn kind_of(h: &CodeHighlight, line: usize, needle: &str) -> CodeTokenKind {
        let text = &h.lines[line].text;
        let at = text.find(needle).unwrap_or_else(|| panic!("{needle:?} is not on line {line}: {text:?}"));
        let (start, end) = (utf16_len(&text[..at]), utf16_len(&text[..at + needle.len()]));
        let kinds: Vec<CodeTokenKind> = h.lines[line]
            .spans
            .iter()
            .filter(|s| s.start < end && s.end > start)
            .map(|s| s.kind)
            .collect();
        assert!(
            !kinds.is_empty() && kinds.iter().all(|k| *k == kinds[0]),
            "{needle:?} on line {line} is split: {kinds:?} in {:?}",
            h.lines[line].spans
        );
        kinds[0]
    }

    fn assert_kinds(h: &CodeHighlight, expected: &[(usize, &str, CodeTokenKind)]) {
        let wrong: Vec<std::string::String> = expected
            .iter()
            .filter(|(line, needle, kind)| kind_of(h, *line, needle) != *kind)
            .map(|(line, needle, kind)| format!("line {line} {needle:?}: {:?}, expected {kind:?}", kind_of(h, *line, needle)))
            .collect();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    fn plain_line(h: &CodeHighlight, line: usize) -> bool {
        h.lines[line].spans.iter().all(|s| s.kind == Plain)
    }

    // Languages

    #[test]
    fn languages_come_from_the_name_the_extension_then_the_gateway() {
        let detect = |path: &str, gateway: Option<&str>| detect_code_language(path.into(), gateway.map(Into::into));
        use CodeLanguage as L;
        assert_eq!(detect("src/main.rs", None), Some(L::Rust));
        assert_eq!(detect("web/App.TSX", None), Some(L::Tsx));
        assert_eq!(detect("web/app.jsx", Some("jsx")), Some(L::JavaScript));
        assert_eq!(detect("lib/x.mjs", None), Some(L::JavaScript));
        assert_eq!(detect("a.d.ts", None), Some(L::TypeScript));
        assert_eq!(detect("Package.swift", None), Some(L::Swift));
        assert_eq!(detect("build.gradle.kts", None), Some(L::Kotlin));
        assert_eq!(detect("ci.yml", None), Some(L::Yaml));
        assert_eq!(detect("README.md", None), Some(L::Markdown));
        assert_eq!(detect("index.htm", None), Some(L::Html));
        assert_eq!(detect("main.go", None), Some(L::Go));
        assert_eq!(detect("lib.hpp", None), Some(L::Cpp));
        assert_eq!(detect("C:\\work\\tool.py", None), Some(L::Python));
        assert_eq!(detect("deploy/Dockerfile", None), Some(L::Bash));
        assert_eq!(detect("Dockerfile.dev", None), Some(L::Bash));
        assert_eq!(detect("Cargo.lock", None), Some(L::Toml));
        assert_eq!(detect("/home/me/.bashrc", None), Some(L::Bash));
        assert_eq!(detect(".env.local", None), Some(L::Bash));
        assert_eq!(detect("Gemfile", None), Some(L::Ruby));
        // The path wins over the gateway; the gateway decides when the path says nothing.
        assert_eq!(detect("App.kt", Some("java")), Some(L::Kotlin));
        assert_eq!(detect("scripts/run", Some("shell")), Some(L::Bash));
        assert_eq!(detect("notes", Some(" Python ")), Some(L::Python));
        // Plain text.
        assert_eq!(detect("README", None), None);
        assert_eq!(detect("notes.txt", Some("text")), None);
        assert_eq!(detect("icon.svg", Some("xml")), None);
        assert_eq!(detect("big.log", Some("Partial preview")), None);
        assert_eq!(detect("", None), None);
    }

    #[test]
    fn languages_have_labels() {
        assert_eq!(code_language_label(CodeLanguage::Cpp), "C++");
        assert_eq!(code_language_label(CodeLanguage::JavaScript), "JavaScript");
        assert_eq!(code_language_label(CodeLanguage::Tsx), "TSX");
        assert_eq!(code_language_label(CodeLanguage::GraphQl), "GraphQL");
    }

    // Grammars

    #[cfg(feature = "code-engine")]
    #[test]
    fn every_grammar_whose_feature_is_on_compiles_its_queries() {
        for grammar in engine::ALL {
            assert_eq!(engine::config(grammar).is_some(), grammar.enabled(), "{grammar:?}");
        }
    }

    #[test]
    fn a_language_uses_its_grammar_only_when_its_feature_is_on() {
        use CodeLanguage as L;
        let features = [
            (L::Html, cfg!(feature = "lang-html")),
            (L::Css, cfg!(feature = "lang-css")),
            (L::JavaScript, cfg!(feature = "lang-javascript")),
            (L::TypeScript, cfg!(feature = "lang-typescript")),
            (L::Tsx, cfg!(feature = "lang-typescript")),
            (L::Json, cfg!(feature = "lang-json")),
            (L::Python, cfg!(feature = "lang-python")),
            (L::Rust, cfg!(feature = "lang-rust")),
            (L::Swift, cfg!(feature = "lang-swift")),
            (L::Kotlin, cfg!(feature = "lang-kotlin")),
            (L::Bash, cfg!(feature = "lang-bash")),
            (L::Markdown, cfg!(feature = "lang-markdown")),
            (L::Yaml, cfg!(feature = "lang-yaml")),
            (L::Toml, cfg!(feature = "lang-toml")),
            (L::Go, false),
            (L::C, false),
            (L::Sql, false),
        ];
        for (language, on) in features {
            let expected = if on { CodeHighlightEngine::TreeSitter } else { CodeHighlightEngine::Fallback };
            assert_eq!(highlighted("x = 1\n", language).engine, expected, "{language:?}");
            let empty = highlighted("", language);
            assert_eq!((empty.engine, empty.lines.len()), (expected, 1), "{language:?}");
        }
    }

    #[cfg(not(feature = "lang-rust"))]
    #[test]
    fn without_its_grammar_rust_goes_through_the_line_tokenizer() {
        let h = highlighted("fn main() { \"s\" } // c", CodeLanguage::Rust);
        assert_eq!(h.engine, CodeHighlightEngine::Fallback);
        assert_kinds(&h, &[(0, "fn", Keyword), (0, "\"s\"", String), (0, "// c", Comment), (0, "main", Plain)]);
    }

    #[test]
    fn a_language_without_a_grammar_goes_through_the_line_tokenizer() {
        let h = highlighted("package main\nfunc main() { return 0x1F } // done\n", CodeLanguage::Go);
        assert_eq!(h.engine, CodeHighlightEngine::Fallback);
        assert_kinds(&h, &[(0, "package", Keyword), (1, "func", Keyword), (1, "0x1F", Number), (1, "// done", Comment), (1, "main", Plain)]);
        assert_eq!(h.lines.len(), 3);
        assert!(h.lines[2].spans.is_empty());
    }

    #[test]
    fn plain_text_is_one_plain_span_a_line() {
        let h = highlight_code("fn x() {}\r\n\r\n  é".into(), None);
        assert_eq!(h.engine, CodeHighlightEngine::Fallback);
        let lines: Vec<(&str, Vec<CodeSpan>)> = h.lines.iter().map(|l| (l.text.as_str(), l.spans.clone())).collect();
        assert_eq!(
            lines,
            vec![
                ("fn x() {}", vec![CodeSpan { start: 0, end: 9, kind: Plain }]),
                ("", vec![]),
                ("  é", vec![CodeSpan { start: 0, end: 3, kind: Plain }]),
            ]
        );
        assert_eq!(highlight_code(std::string::String::new(), None).lines, vec![CodeLine { text: std::string::String::new(), spans: vec![] }]);
    }

    // Golden highlighting, one realistic snippet a language.

    #[cfg(feature = "lang-rust")]
    #[test]
    fn rust() {
        let h = highlighted(
            "/// Adds one.\n#[inline]\npub fn add(x: i32) -> i32 {\n    let s = \"hi\"; // note\n    println!(\"{s}\");\n    self.x * 2\n}\n",
            CodeLanguage::Rust,
        );
        assert_eq!(h.engine, CodeHighlightEngine::TreeSitter);
        assert_kinds(
            &h,
            &[
                (0, "/// Adds one.", Comment),
                (1, "inline", Attribute),
                (2, "pub", Keyword),
                (2, "fn", Keyword),
                (2, "add", Function),
                (2, "i32", Type),
                (3, "let", Keyword),
                (3, "\"hi\"", String),
                (3, "// note", Comment),
                (4, "println!", Function),
                (5, "self", VariableBuiltin),
                (5, "*", Operator),
                // The crate's query colours Rust's numbers as constants.
                (5, "2", Constant),
            ],
        );
    }

    #[cfg(feature = "lang-python")]
    #[test]
    fn python() {
        let h = highlighted(
            "import os\n@cache\ndef greet(name: str) -> str:\n    \"\"\"Say hi.\"\"\"\n    return f\"hi {name}\" if name else None  # done\nclass Box:\n    pass\n",
            CodeLanguage::Python,
        );
        assert_kinds(
            &h,
            &[
                (0, "import", Keyword),
                (1, "@cache", Function),
                (2, "def", Keyword),
                (2, "greet", Function),
                (2, "str", Type),
                (3, "\"\"\"Say hi.\"\"\"", String),
                (4, "return", Keyword),
                (4, "f\"hi ", String),
                (4, "{", Punctuation),
                // An f-string's expression is code, not string.
                (4, "name", Plain),
                (4, "None", Constant),
                (4, "# done", Comment),
                (5, "Box", Type),
                (6, "pass", Keyword),
            ],
        );
    }

    #[cfg(feature = "lang-javascript")]
    #[test]
    fn javascript_and_jsx() {
        let h = highlighted(
            "// greet\nconst greet = (name) => `hi ${name}`;\nclass Box extends Base {}\nexport default function render() { return <div className=\"a\">{greet(\"x\")}</div>; }\n",
            CodeLanguage::JavaScript,
        );
        assert_kinds(
            &h,
            &[
                (0, "// greet", Comment),
                (1, "const", Keyword),
                (1, "greet", Function),
                (1, "=>", Operator),
                (1, "`hi ", String),
                (1, "${", Punctuation),
                (2, "class", Keyword),
                (2, "Box", Type),
                (3, "export", Keyword),
                (3, "render", Function),
                (3, "div", Tag),
                (3, "className", Attribute),
                (3, "\"x\"", String),
                (3, "greet", Function),
            ],
        );
    }

    #[cfg(feature = "lang-typescript")]
    #[test]
    fn typescript_and_tsx() {
        let h = highlighted(
            "interface User { name: string; age?: number }\ntype Id = string | number;\nexport function load(id: Id): Promise<User> { return fetch(`/u/${id}`) as any; }\n",
            CodeLanguage::TypeScript,
        );
        assert_kinds(
            &h,
            &[
                (0, "interface", Keyword),
                (0, "User", Type),
                (0, "string", Type),
                (1, "type", Keyword),
                (1, "Id", Type),
                (2, "function", Keyword),
                (2, "load", Function),
                (2, "Promise", Type),
                (2, "`/u/", String),
            ],
        );
        let h = highlighted("const App = (p: Props) => <div title=\"t\">{p.n}</div>;\n", CodeLanguage::Tsx);
        assert_kinds(&h, &[(0, "const", Keyword), (0, "Props", Type), (0, "div", Tag), (0, "title", Attribute), (0, "\"t\"", String)]);
    }

    #[cfg(feature = "lang-json")]
    #[test]
    fn json() {
        let h = highlighted("{\n  \"name\": \"x\",\n  \"n\": 1.5,\n  \"ok\": true,\n  \"none\": null\n}\n", CodeLanguage::Json);
        assert_kinds(
            &h,
            &[(1, "\"name\"", Property), (1, "\"x\"", String), (2, "1.5", Number), (3, "true", Constant), (4, "null", Constant)],
        );
    }

    #[cfg(feature = "lang-css")]
    #[test]
    fn css() {
        let h = highlighted(
            "/* card */\n.box > a:hover { color: #fff; margin: 0 4px; }\n@media screen { p { width: calc(100% - 2px); } }\n",
            CodeLanguage::Css,
        );
        assert_kinds(
            &h,
            &[
                (0, "/* card */", Comment),
                (1, "box", Property),
                (1, "a", Tag),
                (1, "hover", Attribute),
                (1, "color", Property),
                (1, "#", Punctuation),
                (1, "fff", String),
                (1, "4", Number),
                (1, "px", Type),
                (2, "@media", Keyword),
                (2, "calc", Function),
            ],
        );
    }

    #[cfg(feature = "lang-html")]
    #[test]
    fn html() {
        let h = highlighted(
            "<!-- note -->\n<div class=\"box\">Hi &amp; bye</div>\n<script>const x = 1;</script>\n<style>p { color: red; }</style>\n",
            CodeLanguage::Html,
        );
        // The quotes around an attribute value are not part of the string.
        assert_kinds(&h, &[(0, "<!-- note -->", Comment), (1, "div", Tag), (1, "class", Attribute), (1, "box", String), (1, "Hi", Plain)]);
        // Script and style are highlighted as JavaScript and CSS (injections).
        if cfg!(feature = "lang-javascript") {
            assert_kinds(&h, &[(2, "const", Keyword), (2, "1", Number)]);
        }
        if cfg!(feature = "lang-css") {
            assert_kinds(&h, &[(3, "color", Property)]);
        }
    }

    #[cfg(feature = "lang-swift")]
    #[test]
    fn swift() {
        let h = highlighted(
            "import SwiftUI\n/// A view.\nstruct ContentView: View {\n    @State private var count = 0 // taps\n    var body: some View { Text(\"Hi \\(count)\") }\n    func bump() -> Int { return count + 1 }\n}\n",
            CodeLanguage::Swift,
        );
        assert_kinds(
            &h,
            &[
                (0, "import", Keyword),
                (1, "/// A view.", Comment),
                (2, "struct", Keyword),
                (2, "ContentView", Type),
                (3, "@State", Attribute),
                (3, "private", Keyword),
                (3, "var", Keyword),
                (3, "0", Number),
                (3, "// taps", Comment),
                (4, "\"Hi ", String),
                (5, "func", Keyword),
                (5, "bump", Function),
                (5, "Int", Type),
                (5, "return", Keyword),
            ],
        );
    }

    #[cfg(feature = "lang-kotlin")]
    #[test]
    fn kotlin() {
        let h = highlighted(
            "package app.demo\nimport kotlin.math.max\n/* Block */\n@Suppress(\"x\")\ndata class User(val name: String, val age: Int = 0)\nfun greet(user: User?): String {\n    val n = user?.name ?: \"anon\" // fallback\n    return \"Hi $n ${n.length}\" + max(1, 2).toString() + true\n}\n",
            CodeLanguage::Kotlin,
        );
        assert_kinds(
            &h,
            &[
                (0, "package", Keyword),
                (1, "import", Keyword),
                (2, "/* Block */", Comment),
                (3, "@Suppress", Attribute),
                (3, "\"x\"", String),
                (4, "data", Keyword),
                (4, "class", Keyword),
                (4, "User", Type),
                (4, "val", Keyword),
                (4, "String", Type),
                (4, "0", Number),
                (5, "fun", Keyword),
                (5, "greet", Function),
                (6, "?.", Operator),
                (6, "name", Property),
                (6, "?:", Operator),
                (6, "\"anon\"", String),
                (6, "// fallback", Comment),
                (7, "return", Keyword),
                // kotlin-ng reads `$n` as string content; `${…}` is an interpolation.
                (7, "\"Hi $n ", String),
                (7, "${", Punctuation),
                (7, "length", Property),
                (7, "max", Function),
                (7, "toString", Function),
                (7, "true", Constant),
            ],
        );
    }

    #[cfg(feature = "lang-bash")]
    #[test]
    fn bash() {
        let h = highlighted(
            "#!/bin/bash\n# setup\nexport NAME=\"world\"\nif [ -n \"$NAME\" ]; then\n  echo \"hi\" | grep -v x\nfi\nfunction greet { unset x; }\n",
            CodeLanguage::Bash,
        );
        assert_kinds(
            &h,
            &[
                (0, "#!/bin/bash", Comment),
                (1, "# setup", Comment),
                (2, "export", Keyword),
                (2, "NAME", Property),
                (2, "\"world\"", String),
                (3, "if", Keyword),
                (3, "then", Keyword),
                (4, "echo", Function),
                (4, "-v", Constant),
                (5, "fi", Keyword),
                (6, "function", Keyword),
                (6, "greet", Function),
                (6, "unset", Keyword),
            ],
        );
    }

    #[cfg(feature = "lang-markdown")]
    #[test]
    fn markdown() {
        let h = highlighted(
            "# Title *here*\nSome **bold** and `code` with [link](https://x.y).\n- item\n```rust\nfn main() {}\n```\n",
            CodeLanguage::Markdown,
        );
        assert_kinds(
            &h,
            &[
                (0, "#", Punctuation),
                (0, "Title", Heading),
                (0, "here", Emphasis),
                (1, "Some", Plain),
                (1, "bold", Strong),
                (1, "code", String),
                (1, "link", Link),
                (1, "https://x.y", Link),
                (2, "-", Punctuation),
                (3, "```", Punctuation),
            ],
        );
        // A fenced block is highlighted in its language (its first token included); without a
        // language it is a literal, with one we lack it is plain.
        if cfg!(feature = "lang-rust") {
            assert_kinds(&h, &[(3, "rust", String), (4, "fn", Keyword), (4, "main", Function), (4, "()", Punctuation)]);
        }
        let h = highlighted("# *Lead* title
```
raw text
```
```cobol
DISPLAY X
```
", CodeLanguage::Markdown);
        assert_kinds(&h, &[(0, "Lead", Emphasis), (0, "title", Heading), (2, "raw text", String), (5, "DISPLAY X", Plain)]);
    }

    #[cfg(feature = "lang-yaml")]
    #[test]
    fn yaml() {
        let h = highlighted("# config\nname: app\nport: 8080\ndebug: true\ntags: [a, \"b\"]\nbase: &base x\n", CodeLanguage::Yaml);
        assert_kinds(
            &h,
            &[
                (0, "# config", Comment),
                (1, "name", Property),
                (1, "app", String),
                (2, "8080", Number),
                (3, "true", Constant),
                (4, "\"b\"", String),
                (5, "base", Property),
            ],
        );
    }

    #[cfg(feature = "lang-toml")]
    #[test]
    fn toml() {
        let h = highlighted("# Cargo\n[package]\nname = \"demo\"\nversion = 1\nenabled = true\ndate = 1979-05-27\n", CodeLanguage::Toml);
        assert_kinds(
            &h,
            &[
                (0, "# Cargo", Comment),
                (1, "package", Type),
                // Keys are properties (the crate's query would color them as types).
                (2, "name", Property),
                (2, "=", Operator),
                (2, "\"demo\"", String),
                (3, "1", Number),
                (4, "true", Constant),
                (5, "1979-05-27", String),
            ],
        );
    }

    // Constructs over several lines are split into per-line spans.

    #[cfg(feature = "lang-rust")]
    #[test]
    fn a_block_comment_and_a_string_over_several_lines() {
        let h = highlighted("let a = 1; /* one\ntwo\nthree */ let b = \"x\ny\";\n", CodeLanguage::Rust);
        assert_kinds(
            &h,
            &[
                (0, "let", Keyword),
                (0, "/* one", Comment),
                (1, "two", Comment),
                (2, "three */", Comment),
                (2, "let", Keyword),
                (2, "\"x", String),
                (3, "y\"", String),
                (3, ";", Punctuation),
            ],
        );
        assert_eq!(h.lines[1].spans, vec![CodeSpan { start: 0, end: 3, kind: Comment }]);
    }

    #[cfg(feature = "lang-javascript")]
    #[test]
    fn a_template_string_over_several_lines() {
        let h = highlighted("const s = `a\nb ${x}\nc`;\n", CodeLanguage::JavaScript);
        assert_kinds(&h, &[(0, "`a", String), (1, "b ", String), (1, "${", Punctuation), (1, "x", Plain), (2, "c`", String), (2, ";", Punctuation)]);
    }

    #[cfg(feature = "lang-python")]
    #[test]
    fn a_docstring_over_several_lines() {
        let h = highlighted("def f():\n    \"\"\"One.\n\n    Two.\n    \"\"\"\n    return 1\n", CodeLanguage::Python);
        assert_kinds(&h, &[(1, "\"\"\"One.", String), (3, "    Two.", String), (4, "    \"\"\"", String), (5, "return", Keyword)]);
        // The empty line inside the string has no span; CRLF endings change nothing.
        assert!(h.lines[2].spans.is_empty());
        let crlf = highlighted("def f():\r\n    \"\"\"One.\r\n    Two.\"\"\"\r\n", CodeLanguage::Python);
        assert_eq!(crlf.lines[1].text, "    \"\"\"One.");
        assert_kinds(&crlf, &[(1, "\"\"\"One.", String), (2, "    Two.\"\"\"", String)]);
    }

    // Offsets are UTF-16 code units.

    #[cfg(feature = "lang-rust")]
    #[test]
    fn offsets_count_utf16_code_units() {
        let h = highlighted("let s = \"é😀中\"; // ok é\n/* 中文 */ let t = 1;\n", CodeLanguage::Rust);
        let span = |line: usize, kind: CodeTokenKind| h.lines[line].spans.iter().find(|s| s.kind == kind).copied().unwrap();
        // `"é😀中"`: quote, é (1), 😀 (2: a surrogate pair), 中 (1), quote.
        assert_eq!(span(0, String), CodeSpan { start: 8, end: 14, kind: String });
        assert_eq!(span(0, Comment), CodeSpan { start: 16, end: 23, kind: Comment });
        assert_eq!(span(1, Comment), CodeSpan { start: 0, end: 8, kind: Comment });
        assert_eq!(span(1, Keyword), CodeSpan { start: 9, end: 12, kind: Keyword });
        let line = &h.lines[0].text;
        assert_eq!(&line[utf16_range_to_bytes(line, 8, 14)], "\"é😀中\"");
    }

    #[test]
    fn the_line_tokenizer_counts_utf16_code_units_too() {
        let h = highlighted("x = \"😀\" # é", CodeLanguage::Ruby);
        assert_eq!(
            h.lines[0].spans,
            vec![
                CodeSpan { start: 0, end: 4, kind: Plain },
                CodeSpan { start: 4, end: 8, kind: String },
                CodeSpan { start: 8, end: 9, kind: Plain },
                CodeSpan { start: 9, end: 12, kind: Comment },
            ]
        );
    }

    #[test]
    fn utf16_ranges_become_byte_ranges() {
        let line = "a😀é中b";
        assert_eq!(utf16_range_to_bytes(line, 0, 1), 0..1);
        assert_eq!(utf16_range_to_bytes(line, 1, 3), 1..5);
        assert_eq!(utf16_range_to_bytes(line, 3, 5), 5..10);
        assert_eq!(utf16_range_to_bytes(line, 5, 6), 10..11);
        // Inside the surrogate pair: the next boundary. Past the end: the end.
        assert_eq!(utf16_range_to_bytes(line, 2, 3), 5..5);
        assert_eq!(utf16_range_to_bytes(line, 4, 99), 7..11);
    }

    // Limits.

    #[cfg(feature = "lang-rust")]
    #[test]
    fn a_line_over_the_character_cap_is_plain() {
        let long = format!("let s = \"{}\";", "é".repeat(MAX_HIGHLIGHTED_LINE_CHARS));
        let h = highlighted(&format!("fn a() {{}}\n{long}\nfn b() {{}}\n"), CodeLanguage::Rust);
        assert_eq!(h.engine, CodeHighlightEngine::TreeSitter);
        assert_eq!(h.lines[1].spans, vec![CodeSpan { start: 0, end: utf16_len(&long), kind: Plain }]);
        assert_kinds(&h, &[(0, "fn", Keyword), (2, "fn", Keyword), (2, "b", Function)]);
    }

    #[test]
    fn lines_past_the_line_cap_are_plain() {
        let text = "let x = 1; // n\n".repeat(MAX_HIGHLIGHTED_LINES + 5);
        for language in [CodeLanguage::Rust, CodeLanguage::Go] {
            let h = highlighted(&text, language);
            assert_eq!(h.lines.len(), MAX_HIGHLIGHTED_LINES + 6);
            assert_eq!(kind_of(&h, MAX_HIGHLIGHTED_LINES - 1, "// n"), Comment, "{language:?}");
            assert!(plain_line(&h, MAX_HIGHLIGHTED_LINES), "{language:?}");
            assert!(plain_line(&h, MAX_HIGHLIGHTED_LINES + 4), "{language:?}");
        }
    }

    #[test]
    fn lines_past_the_byte_cap_are_plain() {
        // 1 501 bytes a line: the lines that end within the cap are highlighted.
        let line = format!("// {}\n", "x".repeat(1_497));
        let text = line.repeat(400);
        let fits = MAX_HIGHLIGHTED_BYTES / line.len();
        for language in [CodeLanguage::Rust, CodeLanguage::Go] {
            let h = highlighted(&text, language);
            assert_eq!(kind_of(&h, fits - 1, "// "), Comment, "{language:?}");
            assert!(plain_line(&h, fits), "{language:?}");
            assert!(plain_line(&h, 399), "{language:?}");
        }
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn a_cancelled_parse_falls_back_to_the_line_tokenizer() {
        let text = "fn main() { let x = \"s\"; } // c\n".repeat(3_000);
        let h = highlight(&text, Some(CodeLanguage::Rust), Some(&AtomicUsize::new(1)));
        assert_tiled(&h);
        assert_eq!(h.engine, CodeHighlightEngine::Fallback);
        assert_kinds(&h, &[(2_999, "fn", Keyword), (2_999, "\"s\"", String), (2_999, "// c", Comment)]);
    }

    #[cfg(feature = "code-engine")]
    #[test]
    fn the_watchdog_raises_the_flag_after_the_timeout() {
        use std::sync::{atomic::Ordering, Arc};
        let flag = Arc::new(AtomicUsize::new(0));
        let _watchdog = Watchdog::start(&flag, Duration::from_millis(10));
        let start = std::time::Instant::now();
        while flag.load(Ordering::SeqCst) == 0 {
            assert!(start.elapsed() < Duration::from_secs(10), "the flag was never raised");
            std::thread::yield_now();
        }
        // Dropped before its timeout, it leaves the flag alone.
        let calm = Arc::new(AtomicUsize::new(0));
        drop(Watchdog::start(&calm, Duration::from_millis(50)));
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(calm.load(Ordering::SeqCst), 0);
    }

    // Find.

    #[test]
    fn find_matches_case_and_several_a_line() {
        let found = |text: &str, query: &str, case_sensitive: bool| -> Vec<(u32, u32, u32)> {
            find_in_code(text.into(), query.into(), case_sensitive).iter().map(|m| (m.line, m.start, m.end)).collect()
        };
        assert_eq!(found("Foo foo FOO", "foo", true), vec![(0, 4, 7)]);
        assert_eq!(found("Foo foo FOO", "foo", false), vec![(0, 0, 3), (0, 4, 7), (0, 8, 11)]);
        assert_eq!(found("ab ab\r\nxab", "ab", true), vec![(0, 0, 2), (0, 3, 5), (1, 1, 3)]);
        // Not overlapping.
        assert_eq!(found("aaaa", "aa", true), vec![(0, 0, 2), (0, 2, 4)]);
        // UTF-16 offsets, with case folding outside ASCII.
        assert_eq!(found("café Café 😀é", "é", true), vec![(0, 3, 4), (0, 8, 9), (0, 12, 13)]);
        assert_eq!(found("café CAFÉ", "Café", false), vec![(0, 0, 4), (0, 5, 9)]);
        assert_eq!(found("ΣΊΣΥΦΟΣ σίσυφος", "σίσυφοσ", false), vec![(0, 0, 7)]);
        assert_eq!(found("中文 😀中", "中", true), vec![(0, 0, 1), (0, 5, 6)]);
        assert_eq!(found("x😀y😀", "😀", false), vec![(0, 1, 3), (0, 4, 6)]);
        // Nothing to find.
        assert!(found("abc", "", false).is_empty());
        assert!(found("a\nb", "a\nb", true).is_empty());
        assert!(found("abc", "abcd", false).is_empty());
        assert!(found("", "a", false).is_empty());
    }

    #[test]
    fn find_stops_at_the_cap() {
        let text = "x".repeat(MAX_FIND_MATCHES + 10);
        assert_eq!(find_in_code(text, "x".into(), true).len(), MAX_FIND_MATCHES);
    }

    // Diff gutter.

    fn marks(diff: &str) -> Vec<(u32, DiffGutterKind)> {
        diff_gutter_marks(diff.into()).iter().map(|m| (m.line, m.kind)).collect()
    }

    #[test]
    fn gutter_marks_added_modified_and_deleted_lines() {
        use DiffGutterKind::*;
        let header = "diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n";
        assert_eq!(marks(&format!("{header}@@ -1,2 +1,3 @@\n a\n+b\n c\n")), vec![(1, Added)]);
        assert_eq!(marks(&format!("{header}@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n")), vec![(1, Modified)]);
        // More added than removed: the rest are added; more removed: only the changed lines.
        assert_eq!(marks(&format!("{header}@@ -1,3 +1,4 @@\n a\n-b\n+B\n+C\n c\n")), vec![(1, Modified), (2, Added)]);
        assert_eq!(marks(&format!("{header}@@ -1,4 +1,3 @@\n a\n-b\n-c\n+B\n d\n")), vec![(1, Modified)]);
        // A removal marks the line after it…
        assert_eq!(marks(&format!("{header}@@ -1,3 +1,2 @@\n a\n-b\n c\n")), vec![(1, Deleted)]);
        assert_eq!(marks(&format!("{header}@@ -1,3 +1,2 @@\n-a\n b\n c\n")), vec![(0, Deleted)]);
        // …or the one before it at the end of the file, or of a hunk without context.
        assert_eq!(marks(&format!("{header}@@ -1,3 +1,2 @@\n a\n b\n-c\n")), vec![(1, Deleted)]);
        assert_eq!(marks(&format!("{header}@@ -5,2 +4,0 @@\n-x\n-y\n")), vec![(3, Deleted)]);
        assert_eq!(marks(&format!("{header}@@ -1,2 +0,0 @@\n-x\n-y\n")), vec![(0, Deleted)]);
        // "\ No newline at end of file" between the halves of a change.
        assert_eq!(marks(&format!("{header}@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+a\n")), vec![(0, Modified)]);
    }

    #[test]
    fn gutter_marks_for_a_new_file_several_hunks_and_only_the_first_file() {
        use DiffGutterKind::*;
        assert_eq!(
            marks("diff --git a/n b/n\nnew file mode 100644\n--- /dev/null\n+++ b/n\n@@ -0,0 +1,2 @@\n+x\n+y\n"),
            vec![(0, Added), (1, Added)]
        );
        let diff = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n@@ -20,3 +20,4 @@ fn x() {\n t\n+u\n v\n w\n@@ -40,3 +41,2 @@\n p\n-q\n r\ndiff --git a/g b/g\n--- a/g\n+++ b/g\n@@ -1 +1 @@\n-z\n+Z\n";
        assert_eq!(marks(diff), vec![(1, Modified), (20, Added), (41, Deleted)]);
        assert!(marks("").is_empty());
    }
}
