//! Unified diffs (`git diff`, the checkpoint manager's diffs) split into typed lines with old and
//! new line numbers, for the native diff view.

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DiffLineKind {
    /// `diff --git a/x b/x`: a new file starts.
    File,
    /// `index …`, `--- a/x`, `+++ b/x`, mode and rename lines, `\ No newline at end of file`.
    Meta,
    /// `@@ -a,b +c,d @@ …`.
    Hunk,
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    /// The line without its `+` / `-` / ` ` marker (headers whole).
    pub text: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
}

/// More lines than this are cut, with a closing `Meta` line saying how many were left out.
pub const MAX_DIFF_LINES: usize = 20_000;

pub(crate) fn hunk_starts(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(' ')?;
    let new = rest.strip_prefix('+')?.split([' ', '@']).next()?;
    let start = |s: &str| s.split(',').next()?.parse::<u32>().ok();
    Some((start(old)?, start(new)?))
}

#[uniffi::export]
pub fn parse_unified_diff(diff: String) -> Vec<DiffLine> {
    let mut out = Vec::new();
    let (mut old, mut new) = (0u32, 0u32);
    let mut in_hunk = false;
    let total = diff.lines().count();
    for line in diff.lines() {
        if out.len() == MAX_DIFF_LINES {
            out.push(DiffLine { kind: DiffLineKind::Meta, text: format!("… {} more lines not shown", total - MAX_DIFF_LINES), old_line: None, new_line: None });
            break;
        }
        let meta = |text: &str| DiffLine { kind: DiffLineKind::Meta, text: text.to_owned(), old_line: None, new_line: None };
        if line.starts_with("diff --git ") || line.starts_with("diff --cc ") {
            in_hunk = false;
            out.push(DiffLine { kind: DiffLineKind::File, text: line.to_owned(), old_line: None, new_line: None });
        } else if let Some((o, n)) = hunk_starts(line) {
            in_hunk = true;
            old = o;
            new = n;
            out.push(DiffLine { kind: DiffLineKind::Hunk, text: line.to_owned(), old_line: None, new_line: None });
        } else if !in_hunk || line.starts_with('\\') {
            out.push(meta(line));
        } else if let Some(text) = line.strip_prefix('+') {
            out.push(DiffLine { kind: DiffLineKind::Added, text: text.to_owned(), old_line: None, new_line: Some(new) });
            new += 1;
        } else if let Some(text) = line.strip_prefix('-') {
            out.push(DiffLine { kind: DiffLineKind::Removed, text: text.to_owned(), old_line: Some(old), new_line: None });
            old += 1;
        } else {
            let text = line.strip_prefix(' ').unwrap_or(line);
            out.push(DiffLine { kind: DiffLineKind::Context, text: text.to_owned(), old_line: Some(old), new_line: Some(new) });
            old += 1;
            new += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_typed_and_numbered() {
        let diff = "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -3,3 +3,4 @@ fn main() {\n keep\n-old\n+new\n+more\n tail\n\\ No newline at end of file\n";
        let lines = parse_unified_diff(diff.into());
        let kinds: Vec<DiffLineKind> = lines.iter().map(|l| l.kind).collect();
        use DiffLineKind::*;
        assert_eq!(kinds, vec![File, Meta, Meta, Meta, Hunk, Context, Removed, Added, Added, Context, Meta]);
        let numbered: Vec<(Option<u32>, Option<u32>, &str)> = lines[5..10].iter().map(|l| (l.old_line, l.new_line, l.text.as_str())).collect();
        assert_eq!(numbered, vec![(Some(3), Some(3), "keep"), (Some(4), None, "old"), (None, Some(4), "new"), (None, Some(5), "more"), (Some(5), Some(6), "tail")]);
        assert_eq!(lines[2].text, "--- a/src/a.rs", "headers before the first hunk are not removals");
    }

    #[test]
    fn a_new_file_and_an_empty_diff() {
        let lines = parse_unified_diff("--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1 @@\n+hi\n".into());
        assert_eq!((lines[3].kind, lines[3].new_line), (DiffLineKind::Added, Some(1)));
        assert!(parse_unified_diff(String::new()).is_empty());
    }
}
