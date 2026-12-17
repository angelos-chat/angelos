//! Workspace rail pure rules and tier-2 syntax highlighter tokens, shared across macOS and Android.

use crate::workspace::{FsTextFile, GatewayProcess};

/// Lines past this are shown plain so a huge file never stalls the viewer.
pub const MAX_HIGHLIGHTED_LINES: usize = 5_000;
/// Lines longer than this character count are shown plain.
pub const MAX_HIGHLIGHTED_LINE_CHARS: usize = 2_000;

/// Kind of a highlighted run in a source line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SyntaxTokenKind {
    Plain,
    Keyword,
    String,
    Comment,
    Number,
}

/// A run of one kind in a highlighted line.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SyntaxToken {
    pub kind: SyntaxTokenKind,
    pub text: String,
}

fn language_family(language: &str) -> &str {
    match language {
        "typescript" | "tsx" | "jsx" | "javascript" => "javascript",
        "cpp" | "c" => "c",
        "kotlin" | "java" => "java",
        other => other,
    }
}

fn line_comment_markers(language: &str) -> &'static [&'static str] {
    match language_family(language) {
        "python" | "shell" | "ruby" | "yaml" | "toml" | "ini" => &["#"],
        "sql" | "lua" => &["--"],
        "rust" | "javascript" | "go" | "c" | "java" | "swift" | "graphql" | "css" => &["//"],
        _ => &[],
    }
}

fn language_keywords(language: &str) -> &'static [&'static str] {
    match language_family(language) {
        "rust" => &[
            "as", "async", "await", "break", "const", "continue", "crate", "else", "enum",
            "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
            "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
            "trait", "true", "type", "unsafe", "use", "where", "while", "dyn",
        ],
        "python" => &[
            "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
            "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import",
            "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return",
            "True", "try", "while", "with", "yield",
        ],
        "javascript" => &[
            "async", "await", "break", "case", "catch", "class", "const", "continue", "default",
            "delete", "do", "else", "export", "extends", "false", "finally", "for", "function",
            "if", "import", "in", "instanceof", "let", "new", "null", "return", "static", "super",
            "switch", "this", "throw", "true", "try", "typeof", "undefined", "var", "void",
            "while", "yield", "from", "of",
        ],
        "go" => &[
            "break", "case", "chan", "const", "continue", "default", "defer", "else",
            "fallthrough", "for", "func", "go", "goto", "if", "import", "interface", "map",
            "package", "range", "return", "select", "struct", "switch", "type", "var", "nil",
            "true", "false",
        ],
        "shell" => &[
            "if", "then", "else", "elif", "fi", "for", "while", "do", "done", "case", "esac",
            "in", "function", "return", "export", "local",
        ],
        "c" => &[
            "auto", "break", "case", "char", "const", "continue", "default", "do", "double",
            "else", "enum", "extern", "float", "for", "if", "int", "long", "return", "short",
            "signed", "sizeof", "static", "struct", "switch", "typedef", "union", "unsigned",
            "void", "while", "class", "namespace", "public", "private", "template", "true",
            "false", "nullptr",
        ],
        "java" => &[
            "abstract", "class", "extends", "final", "for", "if", "else", "implements", "import",
            "interface", "new", "package", "private", "protected", "public", "return", "static",
            "super", "this", "throw", "throws", "try", "catch", "void", "while", "true", "false",
            "null", "val", "var", "fun", "when", "object",
        ],
        "ruby" => &[
            "begin", "class", "def", "do", "else", "elsif", "end", "ensure", "false", "for", "if",
            "module", "nil", "require", "rescue", "return", "self", "true", "unless", "until",
            "while", "yield",
        ],
        "sql" => &[
            "select", "from", "where", "insert", "into", "update", "delete", "create", "table",
            "join", "left", "right", "on", "and", "or", "not", "null", "order", "by", "group",
            "limit", "values", "set", "as", "primary", "key", "SELECT", "FROM", "WHERE", "INSERT",
            "INTO", "UPDATE", "DELETE", "CREATE", "TABLE", "JOIN", "ON", "AND", "OR", "NOT",
            "NULL", "ORDER", "BY", "GROUP", "LIMIT", "VALUES", "SET", "AS",
        ],
        "json" => &["true", "false", "null"],
        "yaml" => &["true", "false", "null", "yes", "no"],
        "toml" => &["true", "false"],
        _ => &[],
    }
}

/// Split `text` into lines of syntax tokens for the tier-2 file viewer highlighter.
#[uniffi::export]
pub fn highlight_syntax(text: String, language: String) -> Vec<Vec<SyntaxToken>> {
    let words = language_keywords(&language);
    let comments = line_comment_markers(&language);
    let plain_only = words.is_empty() && comments.is_empty();
    text.split('\n')
        .enumerate()
        .map(|(index, line)| {
            if plain_only || index >= MAX_HIGHLIGHTED_LINES {
                return vec![SyntaxToken {
                    kind: SyntaxTokenKind::Plain,
                    text: line.to_owned(),
                }];
            }
            let chars: Vec<char> = line.chars().collect();
            if chars.len() > MAX_HIGHLIGHTED_LINE_CHARS {
                return vec![SyntaxToken {
                    kind: SyntaxTokenKind::Plain,
                    text: line.to_owned(),
                }];
            }
            tokenize_line(&chars, words, comments)
        })
        .collect()
}

/// One line through the tier-2 tokenizer (`highlight_syntax`'s rules, without its caps): the code
/// view's fallback for a language without a grammar (`code_view.rs`).
pub(crate) fn fallback_line_tokens(line: &str, language: &str) -> Vec<SyntaxToken> {
    let words = language_keywords(language);
    let comments = line_comment_markers(language);
    if words.is_empty() && comments.is_empty() {
        return vec![SyntaxToken {
            kind: SyntaxTokenKind::Plain,
            text: line.to_owned(),
        }];
    }
    let chars: Vec<char> = line.chars().collect();
    tokenize_line(&chars, words, comments)
}

fn starts_with_chars(chars: &[char], marker: &[char], at: usize) -> bool {
    at + marker.len() <= chars.len() && &chars[at..at + marker.len()] == marker
}

fn tokenize_line(
    chars: &[char],
    keywords: &[&str],
    comments: &[&str],
) -> Vec<SyntaxToken> {
    let mut tokens: Vec<SyntaxToken> = Vec::new();
    let mut plain = String::new();
    let flush = |plain: &mut String, tokens: &mut Vec<SyntaxToken>| {
        if !plain.is_empty() {
            tokens.push(SyntaxToken {
                kind: SyntaxTokenKind::Plain,
                text: std::mem::take(plain),
            });
        }
    };
    let markers: Vec<Vec<char>> = comments.iter().map(|m| m.chars().collect()).collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if markers.iter().any(|m| starts_with_chars(chars, m, i)) {
            flush(&mut plain, &mut tokens);
            tokens.push(SyntaxToken {
                kind: SyntaxTokenKind::Comment,
                text: chars[i..].iter().collect(),
            });
            return tokens;
        }
        if starts_with_chars(chars, &['/', '*'], i) {
            if let Some(close) =
                (i + 2..chars.len()).find(|&idx| starts_with_chars(chars, &['*', '/'], idx))
            {
                flush(&mut plain, &mut tokens);
                tokens.push(SyntaxToken {
                    kind: SyntaxTokenKind::Comment,
                    text: chars[i..close + 2].iter().collect(),
                });
                i = close + 2;
                continue;
            }
        }
        if c == '"' || c == '\'' || c == '`' {
            flush(&mut plain, &mut tokens);
            let mut j = i + 1;
            while j < chars.len() && chars[j] != c {
                j += if chars[j] == '\\' { 2 } else { 1 };
            }
            let end = (j + 1).min(chars.len());
            tokens.push(SyntaxToken {
                kind: SyntaxTokenKind::String,
                text: chars[i..end].iter().collect(),
            });
            i = end;
            continue;
        }
        if c.is_numeric()
            && plain
                .chars()
                .last()
                .map(|last| !last.is_alphabetic() && last != '_')
                .unwrap_or(true)
        {
            flush(&mut plain, &mut tokens);
            let mut j = i;
            while j < chars.len()
                && (chars[j].is_numeric()
                    || chars[j] == '.'
                    || chars[j] == '_'
                    || chars[j].is_ascii_hexdigit()
                    || chars[j] == 'x')
            {
                j += 1;
            }
            tokens.push(SyntaxToken {
                kind: SyntaxTokenKind::Number,
                text: chars[i..j].iter().collect(),
            });
            i = j;
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let mut j = i;
            while j < chars.len()
                && (chars[j].is_alphabetic() || chars[j].is_numeric() || chars[j] == '_')
            {
                j += 1;
            }
            let word: String = chars[i..j].iter().collect();
            if keywords.contains(&word.as_str()) {
                flush(&mut plain, &mut tokens);
                tokens.push(SyntaxToken {
                    kind: SyntaxTokenKind::Keyword,
                    text: word,
                });
            } else {
                plain.push_str(&word);
            }
            i = j;
            continue;
        }
        plain.push(c);
        i += 1;
    }
    flush(&mut plain, &mut tokens);
    if tokens.is_empty() {
        vec![SyntaxToken {
            kind: SyntaxTokenKind::Plain,
            text: String::new(),
        }]
    } else {
        tokens
    }
}

/// Whether `path` has a recognised image file extension (`FileKinds.isImage`).
#[uniffi::export]
pub fn is_image_file(path: String) -> bool {
    let file_name = path.rsplit('/').next().unwrap_or(&path);
    let Some((stem, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() {
        return false;
    }
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tif" | "tiff" | "heic"
    )
}

/// User-facing error string when `/api/fs/list` answers with an `error_code`.
#[uniffi::export]
pub fn fs_listing_error_message(code: String) -> String {
    match code.as_str() {
        "ENOENT" => "This folder no longer exists on the gateway host.".into(),
        "ENOTDIR" => "This is not a folder.".into(),
        "EACCES" => "The gateway may not read this folder.".into(),
        _ => format!("The folder could not be listed ({code})."),
    }
}

/// Whether `file` was decoded with lossy UTF-8 replacement (`text.utf8.count != byte_size`).
#[uniffi::export]
pub fn file_has_lossy_utf8(file: FsTextFile) -> bool {
    !file.truncated && !file.binary && (file.text.len() as u64) != file.byte_size
}

/// Whether `file` can be edited in the text editor (not truncated, not binary, and exact UTF-8 byte length).
#[uniffi::export]
pub fn file_is_editable(file: FsTextFile) -> bool {
    !file.truncated && !file.binary && (file.text.len() as u64) == file.byte_size
}

/// Normalise a `subagent.*` status string (`SubagentRow.status`).
#[uniffi::export]
pub fn subagent_status(raw: Option<String>, terminal_event: bool) -> String {
    let raw = raw.as_deref().unwrap_or("");
    match raw {
        "completed" | "failed" | "interrupted" => raw.into(),
        "timeout" | "error" => "failed".into(),
        "cancelled" | "canceled" => "interrupted".into(),
        "queued" if !terminal_event => "queued".into(),
        _ => if terminal_event { "failed".into() } else { "running".into() },
    }
}

/// Format a subagent tool call line (`ActivityPane.toolLine`), e.g. `Read File(“src/a.rs”)`.
#[uniffi::export]
pub fn subagent_tool_line(name: String, preview: Option<String>) -> String {
    let label = name
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let Some(preview) = preview else {
        return label;
    };
    let collapsed = preview
        .split(['\n', '\r'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return label;
    }
    let prefix: String = trimmed.chars().take(96).collect();
    format!("{label}(\u{201c}{prefix}\u{201d})")
}

/// Format a running processes/subagents summary (`ActivityPane.formatRunningSummary`), or `None` when both counts are zero.
#[uniffi::export]
pub fn format_running_summary(
    processes: u32,
    subagents: u32,
    process_noun: String,
    process_plural: String,
    agent_noun: String,
    agent_plural: String,
) -> Option<String> {
    let mut parts = Vec::new();
    if processes > 0 {
        parts.push(if processes == 1 {
            format!("1 {process_noun}")
        } else {
            format!("{processes} {process_plural}")
        });
    }
    if subagents > 0 {
        parts.push(if subagents == 1 {
            format!("1 {agent_noun}")
        } else {
            format!("{subagents} {agent_plural}")
        });
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("{} running", parts.join(" \u{00b7} ")))
    }
}

/// Format a duration in seconds compactly (`DurationFormat.compact`).
///
/// Deprecated: the chat's one duration format is `format_duration` (rule R1: `0.8s`, `12s` for a
/// process, not `0.8 s` / `340 ms`). Kept until the Android and iOS tool cards move to it (their
/// chat MRs).
#[uniffi::export]
pub fn format_compact_duration(seconds: f64) -> String {
    let clamped = seconds.max(0.0);
    if clamped < 1.0 {
        return format!("{} ms", (clamped * 1000.0).round() as i64);
    }
    if clamped < 60.0 {
        return format!("{clamped:.1} s");
    }
    let total_seconds = clamped as i64;
    if total_seconds < 3600 {
        return format!("{}m {}s", total_seconds / 60, total_seconds % 60);
    }
    let total_minutes = total_seconds / 60;
    format!("{}h {}m", total_minutes / 60, total_minutes % 60)
}

fn unix_seconds(raw: Option<f64>) -> Option<f64> {
    let raw = raw?;
    if raw <= 0.0 {
        return None;
    }
    Some(if raw > 1e11 { raw / 1000.0 } else { raw })
}

/// Whether `process` is currently running.
#[uniffi::export]
pub fn process_is_running(process: GatewayProcess) -> bool {
    process.status == "running"
}

/// Whether `process` finished with a failure status or non-zero exit code.
#[uniffi::export]
pub fn process_is_failed_or_non_zero(process: GatewayProcess) -> bool {
    process.status != "running"
        && (process.exit_code.unwrap_or(0) != 0
            || process.status == "failed"
            || process.status == "error")
}

/// First non-empty trimmed line of `process.command`, falling back to `process.process_id`.
#[uniffi::export]
pub fn process_command_line(process: GatewayProcess) -> String {
    process
        .command
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
        .unwrap_or(process.process_id)
}

/// Whether `process.command` spans multiple lines after trimming outer whitespace.
#[uniffi::export]
pub fn process_has_multiline_command(process: GatewayProcess) -> bool {
    process.command.trim().contains(['\n', '\r'])
}

/// Normalised start timestamp in Unix seconds (converting millisecond epochs > 1e11).
#[uniffi::export]
pub fn process_started_epoch_seconds(process: GatewayProcess) -> Option<f64> {
    unix_seconds(process.started_epoch)
}

/// Elapsed duration of `process` in seconds given `now_epoch_seconds`.
#[uniffi::export]
pub fn process_duration_seconds(process: GatewayProcess, now_epoch_seconds: f64) -> Option<f64> {
    let start = unix_seconds(process.started_epoch)?;
    let end = unix_seconds(process.exited_at).or_else(|| {
        if process.status == "running" {
            Some(now_epoch_seconds)
        } else {
            None
        }
    })?;
    Some((end - start).max(0.0))
}

/// Compact formatted duration of `process` given `now_epoch_seconds`.
///
/// Deprecated with `format_compact_duration`: a process's time is `process_duration_seconds` in
/// `format_duration`'s `Whole` style (rule R1). Kept until the three apps' processes views move.
#[uniffi::export]
pub fn process_formatted_duration(
    process: GatewayProcess,
    now_epoch_seconds: f64,
) -> Option<String> {
    process_duration_seconds(process, now_epoch_seconds).map(format_compact_duration)
}

/// Display badge string for `process` (`Running`, `exit <code>`, `Stopped`, or `Completed`).
#[uniffi::export]
pub fn process_display_status(process: GatewayProcess) -> String {
    if process.status == "running" {
        return "Running".into();
    }
    if let Some(code) = process.exit_code {
        return format!("exit {code}");
    }
    let lower_status = process.status.to_ascii_lowercase();
    let lower_reason = process
        .completion_reason
        .as_deref()
        .map(str::to_ascii_lowercase);
    if lower_status == "killed"
        || lower_status == "stopped"
        || matches!(lower_reason.as_deref(), Some("killed" | "stopped"))
    {
        return "Stopped".into();
    }
    "Completed".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlighter_marks_keywords_strings_comments_and_numbers() {
        let lines = highlight_syntax(
            "fn add(x: i32) {\n    // note\n    let s = \"hi\"; 42\n}".into(),
            "rust".into(),
        );
        assert_eq!(lines.len(), 4);
        assert!(lines[0]
            .iter()
            .any(|t| t.kind == SyntaxTokenKind::Keyword && t.text == "fn"));
        assert_eq!(
            lines[1],
            vec![
                SyntaxToken {
                    kind: SyntaxTokenKind::Plain,
                    text: "    ".into()
                },
                SyntaxToken {
                    kind: SyntaxTokenKind::Comment,
                    text: "// note".into()
                }
            ]
        );
        assert!(lines[2]
            .iter()
            .any(|t| t.kind == SyntaxTokenKind::Keyword && t.text == "let"));
        assert!(lines[2]
            .iter()
            .any(|t| t.kind == SyntaxTokenKind::String && t.text == "\"hi\""));
        assert!(lines[2]
            .iter()
            .any(|t| t.kind == SyntaxTokenKind::Number && t.text == "42"));

        let unknown = highlight_syntax("anything".into(), "unknown".into());
        assert_eq!(
            unknown,
            vec![vec![SyntaxToken {
                kind: SyntaxTokenKind::Plain,
                text: "anything".into()
            }]]
        );
    }

    #[test]
    fn file_editability_and_lossy_utf8_rules() {
        let clean = FsTextFile {
            path: "/srv/app/a.txt".into(),
            text: "hello\n".into(),
            language: "text".into(),
            mime_type: "text/plain".into(),
            byte_size: 6,
            truncated: false,
            binary: false,
        };
        assert!(file_is_editable(clean.clone()));
        assert!(!file_has_lossy_utf8(clean.clone()));

        let truncated = FsTextFile {
            truncated: true,
            byte_size: 900_000,
            ..clean.clone()
        };
        assert!(!file_is_editable(truncated.clone()));
        assert!(!file_has_lossy_utf8(truncated));

        let binary = FsTextFile {
            binary: true,
            ..clean.clone()
        };
        assert!(!file_is_editable(binary.clone()));
        assert!(!file_has_lossy_utf8(binary));

        let lossy = FsTextFile {
            text: "bad \u{FFFD} byte\n".into(),
            byte_size: 11, // UTF-8 of replacement char is 3 bytes -> text.len() == 13 != 11
            ..clean
        };
        assert!(!file_is_editable(lossy.clone()));
        assert!(file_has_lossy_utf8(lossy));
    }

    #[test]
    fn image_kind_and_listing_errors() {
        assert!(is_image_file("/srv/app/logo.PNG".into()));
        assert!(is_image_file("photo.heic".into()));
        assert!(!is_image_file("/srv/app/.png".into()));
        assert!(!is_image_file("/srv/app/main.rs".into()));

        assert_eq!(
            fs_listing_error_message("ENOENT".into()),
            "This folder no longer exists on the gateway host."
        );
        assert_eq!(
            fs_listing_error_message("ENOTDIR".into()),
            "This is not a folder."
        );
        assert_eq!(
            fs_listing_error_message("EACCES".into()),
            "The gateway may not read this folder."
        );
        assert_eq!(
            fs_listing_error_message("EIO".into()),
            "The folder could not be listed (EIO)."
        );
    }

    #[test]
    fn gateway_process_presentation_helpers() {
        let running = GatewayProcess {
            process_id: "proc_run".into(),
            command: "\n  npm run dev -- --port 3000  \n  echosecond \n".into(),
            status: "running".into(),
            exit_code: None,
            started_epoch: Some(1_700_000_000_000.0), // ms timestamp
            exited_at: None,
            completion_reason: None,
            output_tail: "ready".into(),
        };
        assert!(process_is_running(running.clone()));
        assert!(!process_is_failed_or_non_zero(running.clone()));
        assert_eq!(
            process_command_line(running.clone()),
            "npm run dev -- --port 3000"
        );
        assert!(process_has_multiline_command(running.clone()));
        assert_eq!(
            process_display_status(running.clone()),
            "Running"
        );
        assert_eq!(
            process_started_epoch_seconds(running.clone()),
            Some(1_700_000_000.0)
        );
        assert_eq!(
            process_formatted_duration(running, 1_700_000_065.0).as_deref(),
            Some("1m 5s")
        );

        let failed = GatewayProcess {
            process_id: "proc_fail".into(),
            command: "pytest".into(),
            status: "exited".into(),
            exit_code: Some(2),
            started_epoch: Some(1_700_000_000.0),
            exited_at: Some(1_700_000_004.2),
            completion_reason: None,
            output_tail: "2 failed".into(),
        };
        assert!(!process_is_running(failed.clone()));
        assert!(process_is_failed_or_non_zero(failed.clone()));
        assert!(!process_has_multiline_command(failed.clone()));
        assert_eq!(process_display_status(failed.clone()), "exit 2");
        assert_eq!(
            process_formatted_duration(failed, 1_700_000_100.0).as_deref(),
            Some("4.2 s")
        );
    }

    #[test]
    fn activity_pane_running_summary_and_subagent_helpers() {
        assert_eq!(
            format_running_summary(
                0,
                0,
                "process".into(),
                "processes".into(),
                "agent".into(),
                "agents".into()
            ),
            None
        );
        assert_eq!(
            format_running_summary(
                1,
                0,
                "process".into(),
                "processes".into(),
                "agent".into(),
                "agents".into()
            )
            .as_deref(),
            Some("1 process running")
        );
        assert_eq!(
            format_running_summary(
                2,
                3,
                "process".into(),
                "processes".into(),
                "agent".into(),
                "agents".into()
            )
            .as_deref(),
            Some("2 processes \u{00b7} 3 agents running")
        );
        assert_eq!(
            subagent_tool_line("read_file".into(), Some("src/main.rs\nline2".into())),
            "Read File(\u{201c}src/main.rs line2\u{201d})"
        );
        assert_eq!(subagent_status(Some("timeout".into()), true), "failed");
        assert_eq!(subagent_status(Some("cancelled".into()), false), "interrupted");
        assert_eq!(subagent_status(Some("queued".into()), false), "queued");
        assert_eq!(subagent_status(Some("queued".into()), true), "failed");
    }
}
