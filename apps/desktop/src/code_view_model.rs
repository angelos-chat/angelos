//! Portable (GPUI-free) state and pure logic for the desktop code & diff viewer.

use std::{borrow::Cow, ops::Range, sync::Arc};

use hermes_core::{
    CodeHighlight, CodeHighlightEngine, CodeLanguage, CodeLine, CodeMatch, CodeSpan, CodeTokenKind,
    DiffGutterKind, DiffGutterMark, DiffLine, DiffLineKind, code_language_label,
    detect_code_language, find_in_code, parse_unified_diff,
};

/// Maximum UTF-16 code units drawn on a single row; Copy and Find still use the full text.
pub const MAX_DISPLAY_UTF16: usize = 10_000;
pub const MAX_FIND_MATCHES: usize = hermes_core::code_view::MAX_FIND_MATCHES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindHit { Match, Active }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyledRun { pub kind: CodeTokenKind, pub find: Option<FindHit> }

#[derive(Debug, Clone)]
pub struct HighlightJob { pub rev: u64, pub text: Arc<String>, pub language: CodeLanguage }

#[derive(Debug, Clone)]
pub enum CodeDocKind {
    File {
        language: Option<CodeLanguage>,
        highlight: Arc<CodeHighlight>,
        gutter: Vec<Option<DiffGutterKind>>,
        truncated: bool,
        lossy_utf8: bool,
    },
    Diff { rows: Arc<Vec<DiffLine>>, old_digits: usize, new_digits: usize },
}

#[derive(Debug, Clone)]
pub struct CodeViewModel {
    pub doc_rev: u64,
    pub raw_text: Arc<String>,
    search_text: Arc<String>,
    pub kind: CodeDocKind,
    pub max_cols: usize,
    pub wrap: bool,
    pub query: String,
    pub case_sensitive: bool,
    pub matches: Vec<CodeMatch>,
    pub active_match: Option<usize>,
    pub goto_error: Option<String>,
    pub goto_highlight: Option<usize>,
}

impl Default for CodeViewModel {
    fn default() -> Self {
        let empty = Arc::new(String::new());
        Self {
            doc_rev: 0, raw_text: Arc::clone(&empty), search_text: empty,
            kind: CodeDocKind::File { language: None, highlight: plain_highlight(""), gutter: vec![None], truncated: false, lossy_utf8: false },
            max_cols: 0, wrap: false, query: String::new(), case_sensitive: false,
            matches: Vec::new(), active_match: None, goto_error: None, goto_highlight: None,
        }
    }
}

impl CodeViewModel {
    /// Opens a file immediately as plain lines; returns a `HighlightJob` to run off-main.
    pub fn open_file(
        &mut self, path: String, text: String, gateway_language: Option<String>, truncated: bool, lossy_utf8: bool,
    ) -> Option<HighlightJob> {
        let language = detect_code_language(path, gateway_language);
        let highlight = plain_highlight(&text);
        let cols = max_display_cols(highlight.lines.iter().map(|l| l.text.as_str()));
        let n = highlight.lines.len();
        let raw = Arc::new(text);
        self.set_doc(Arc::clone(&raw), Arc::clone(&raw), cols, CodeDocKind::File {
            language, highlight, gutter: vec![None; n], truncated, lossy_utf8,
        });
        language.map(|language| HighlightJob { rev: self.doc_rev, text: raw, language })
    }

    /// Opens a unified diff with both old/new line numbers and no syntax highlighting (D6).
    pub fn open_diff(&mut self, unified_diff: String) {
        let rows = filter_diff_lines(parse_unified_diff(unified_diff.clone()));
        let max_old = rows.iter().filter_map(|r| r.old_line).max().unwrap_or(0);
        let max_new = rows.iter().filter_map(|r| r.new_line).max().unwrap_or(0);
        let cols = max_display_cols(rows.iter().map(|r| r.text.as_str()));
        let joined = rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>().join("\n");
        self.set_doc(Arc::new(unified_diff), Arc::new(joined), cols, CodeDocKind::Diff {
            rows: Arc::new(rows),
            old_digits: digit_count(max_old.max(1) as usize).max(2),
            new_digits: digit_count(max_new.max(1) as usize).max(2),
        });
    }

    fn set_doc(&mut self, raw: Arc<String>, search: Arc<String>, cols: usize, kind: CodeDocKind) {
        self.doc_rev = self.doc_rev.wrapping_add(1);
        (self.raw_text, self.search_text, self.max_cols, self.kind) = (raw, search, cols, kind);
        self.wrap = false;
        self.query.clear();
        self.matches.clear();
        (self.active_match, self.goto_error, self.goto_highlight) = (None, None, None);
    }

    /// Applies an off-main highlight result only if its revision still matches the open document.
    pub fn apply_highlight(&mut self, rev: u64, highlight: Arc<CodeHighlight>) -> bool {
        if rev != self.doc_rev { return false; }
        let CodeDocKind::File { highlight: slot, gutter, .. } = &mut self.kind else { return false; };
        gutter.resize(highlight.lines.len(), None);
        self.max_cols = max_display_cols(highlight.lines.iter().map(|l| l.text.as_str()));
        *slot = highlight;
        true
    }

    /// Applies diff gutter marks if the revision matches, dropping marks past EOF.
    pub fn apply_gutter(&mut self, rev: u64, marks: &[DiffGutterMark]) -> bool {
        if rev != self.doc_rev { return false; }
        let CodeDocKind::File { highlight, gutter, .. } = &mut self.kind else { return false; };
        *gutter = gutter_for_lines(marks, highlight.lines.len());
        true
    }

    pub fn is_diff(&self) -> bool { matches!(self.kind, CodeDocKind::Diff { .. }) }
    pub fn line_digits(&self) -> usize { digit_count(self.line_count().max(1)).max(2) }
    pub fn toggle_wrap(&mut self) -> bool { self.wrap = !self.wrap; self.wrap }
    pub fn current_match(&self) -> Option<CodeMatch> { self.active_match.and_then(|i| self.matches.get(i).copied()) }

    pub fn line_display_utf16(&self, row: usize) -> u32 {
        let text = match &self.kind {
            CodeDocKind::File { highlight, .. } => highlight.lines.get(row).map(|l| l.text.as_str()),
            CodeDocKind::Diff { rows, .. } => rows.get(row).map(|r| r.text.as_str()),
        };
        text.map_or(0, |t| display_utf16_limit(t).1)
    }

    pub fn active_match_hidden(&self) -> bool {
        let Some(m) = self.current_match() else { return false; };
        (m.start as usize) + 1 >= MAX_DISPLAY_UTF16 && m.start >= self.line_display_utf16(m.line as usize)
    }

    pub fn line_count(&self) -> usize {
        match &self.kind { CodeDocKind::File { highlight, .. } => highlight.lines.len(), CodeDocKind::Diff { rows, .. } => rows.len() }
    }

    pub fn language_label(&self) -> String {
        match &self.kind {
            CodeDocKind::File { language, .. } => language.map(code_language_label).unwrap_or_else(|| "Plain text".into()),
            CodeDocKind::Diff { .. } => "Diff".into(),
        }
    }

    pub fn status_tag(&self) -> Option<&'static str> {
        match &self.kind {
            CodeDocKind::File { truncated: true, .. } => Some("Truncated at 512 KB"),
            CodeDocKind::File { lossy_utf8: true, .. } => Some("Lossy UTF-8 · read-only"),
            _ => None,
        }
    }

    pub fn set_find_query(&mut self, query: String) -> Option<CodeMatch> {
        if self.query == query { return self.current_match(); }
        self.query = query;
        self.recompute_find()
    }

    pub fn toggle_find_case(&mut self) -> Option<CodeMatch> {
        self.case_sensitive = !self.case_sensitive;
        self.recompute_find()
    }

    fn recompute_find(&mut self) -> Option<CodeMatch> {
        if self.query.is_empty() {
            self.matches.clear();
            self.active_match = None;
            return None;
        }
        self.matches = find_in_code((*self.search_text).clone(), self.query.clone(), self.case_sensitive);
        self.active_match = (!self.matches.is_empty()).then_some(0);
        self.current_match()
    }

    pub fn step_find(&mut self, forward: bool) -> Option<CodeMatch> {
        let len = self.matches.len();
        if len == 0 { self.active_match = None; return None; }
        let next = match self.active_match {
            Some(i) if forward => (i + 1) % len,
            Some(i) => (i + len - 1) % len,
            None => 0,
        };
        self.active_match = Some(next);
        self.matches.get(next).copied()
    }

    pub fn find_count_label(&self) -> String {
        if self.query.is_empty() { return String::new(); }
        let Some(idx) = self.active_match else { return "0/0".into(); };
        if self.matches.len() >= MAX_FIND_MATCHES { format!("{}/10,000+", idx + 1) } else { format!("{}/{}", idx + 1, self.matches.len()) }
    }

    /// Matches on 0-based `line` (O(log M)) plus the local index of the active match, if on `line`.
    pub fn matches_on_line(&self, line: u32) -> (&[CodeMatch], Option<usize>) {
        let lo = self.matches.partition_point(|m| m.line < line);
        if lo >= self.matches.len() || self.matches[lo].line != line { return (&[], None); }
        let hi = lo + self.matches[lo..].partition_point(|m| m.line == line);
        (&self.matches[lo..hi], self.active_match.filter(|&a| a >= lo && a < hi).map(|a| a - lo))
    }

    /// Parses a 1-based line number for files only; returns 0-based row index or inline error.
    pub fn parse_go_to_line(&mut self, input: &str) -> Result<usize, String> {
        if self.is_diff() { return Err("Go to line is available for files only.".into()); }
        let max = self.line_count();
        match input.trim().parse::<usize>().ok().filter(|&n| n >= 1 && n <= max) {
            Some(n) => { self.goto_error = None; self.goto_highlight = Some(n - 1); Ok(n - 1) }
            None => {
                let err = if max == 0 { "File is empty.".into() } else { format!("Enter a line from 1 to {max}.") };
                self.goto_error = Some(err.clone());
                Err(err)
            }
        }
    }
}

pub fn plain_highlight(text: &str) -> Arc<CodeHighlight> {
    let lines = text.split('\n').map(|l| CodeLine { text: l.strip_suffix('\r').unwrap_or(l).to_owned(), spans: Vec::new() }).collect();
    Arc::new(CodeHighlight { lines, engine: CodeHighlightEngine::Fallback })
}

fn display_utf16_limit(line: &str) -> (usize, u32) {
    if line.len() <= MAX_DISPLAY_UTF16 {
        return (line.len(), if line.is_ascii() { line.len() } else { line.encode_utf16().count() } as u32);
    }
    let mut utf16 = 0usize;
    for (byte_ix, ch) in line.char_indices() {
        if utf16 + ch.len_utf16() > MAX_DISPLAY_UTF16 { return (byte_ix, utf16 as u32); }
        utf16 += ch.len_utf16();
    }
    (line.len(), utf16 as u32)
}

/// Caps a single rendered row to `MAX_DISPLAY_UTF16` UTF-16 units with a `"… N more chars"` tail.
pub fn display_line(line: &str) -> (Cow<'_, str>, u32, usize) {
    let (byte_ix, utf16) = display_utf16_limit(line);
    if byte_ix == line.len() { return (Cow::Borrowed(line), utf16, 0); }
    let more = line[byte_ix..].chars().count();
    (Cow::Owned(format!("{}… {} more chars", &line[..byte_ix], more)), utf16, more)
}

pub fn filter_diff_lines(parsed: Vec<DiffLine>) -> Vec<DiffLine> {
    let filtered: Vec<DiffLine> = parsed.iter().filter(|l| match l.kind {
        DiffLineKind::File => false,
        DiffLineKind::Meta => !l.text.starts_with("index ") && !l.text.starts_with("--- ") && !l.text.starts_with("+++ "),
        _ => true,
    }).cloned().collect();
    if filtered.is_empty() { parsed } else { filtered }
}

pub fn gutter_for_lines(marks: &[DiffGutterMark], line_count: usize) -> Vec<Option<DiffGutterKind>> {
    let mut out = vec![None; line_count];
    for mark in marks {
        if let Some(slot) = out.get_mut(mark.line as usize) && (*slot).is_none_or(|e| e == DiffGutterKind::Deleted) {
            *slot = Some(mark.kind);
        }
    }
    out
}

/// Merges syntax spans and Find hits on `line` (clamped to `max_utf16`) into UTF-8 byte ranges.
pub fn build_line_runs(
    line: &str, spans: &[CodeSpan], line_matches: &[CodeMatch], active_in_line: Option<usize>, max_utf16: u32,
) -> Vec<(Range<usize>, StyledRun)> {
    let base = utf16_to_byte_runs(line, max_utf16, spans.iter().filter(|s| s.kind != CodeTokenKind::Plain).map(|s| (s.start, s.end, StyledRun { kind: s.kind, find: None })));
    let over = utf16_to_byte_runs(line, max_utf16, line_matches.iter().enumerate().map(|(i, m)| (m.start, m.end, if Some(i) == active_in_line { FindHit::Active } else { FindHit::Match })));
    if over.is_empty() { return base; }
    if base.is_empty() { return over.into_iter().map(|(r, hit)| (r, StyledRun { kind: CodeTokenKind::Plain, find: Some(hit) })).collect(); }
    crate::motion::overlay_ranges(&base, &over, |under, find| StyledRun { kind: under.map_or(CodeTokenKind::Plain, |s| s.kind), find })
}

fn utf16_to_byte_runs<T>(line: &str, max_utf16: u32, items: impl Iterator<Item = (u32, u32, T)>) -> Vec<(Range<usize>, T)> {
    let mut chars = line.char_indices();
    let (mut peek, mut cur_u16, mut out) = (chars.next(), 0u32, Vec::new());
    let mut byte_at = |target: u32| {
        while let Some((byte, ch)) = peek {
            if cur_u16 >= target { return byte; }
            cur_u16 += ch.len_utf16() as u32;
            peek = chars.next();
        }
        line.len()
    };
    for (start, end, val) in items {
        if start >= max_utf16 { break; }
        let (s, e) = (byte_at(start), byte_at(end.min(max_utf16)));
        if s < e { out.push((s..e, val)); }
    }
    out
}

/// Returns `Some(offset_in_item)` when the row (or wrapped segment at `col_u16`) is outside
/// `[vp_top, vp_bottom]` and should be scrolled to; `None` if already visible.
#[allow(clippy::too_many_arguments)]
pub fn reveal_row_offset(
    vp_top: f32, vp_bottom: f32, vp_w: f32, item_bounds: Option<(f32, f32)>,
    wrap: bool, col_u16: u32, line_vis_u16: u32, char_w: f32, line_h: f32,
) -> Option<f32> {
    let (vp_h, pad, col) = (vp_bottom - vp_top, ((vp_bottom - vp_top) - line_h).max(0.) * 0.25, col_u16.min(line_vis_u16) as f32);
    let in_vp = |t: f32, b: f32| t >= vp_top && t < vp_bottom && (b <= vp_bottom || b - t >= vp_h);
    if vp_h > 0. && let Some((top, bottom)) = item_bounds {
        let row_h = bottom - top;
        if !wrap || row_h <= vp_h { return (!in_vp(top, bottom)).then_some(0.); }
        let max_off = (row_h - line_h).max(0.);
        let seg_y = if line_vis_u16 > 0 { (col / line_vis_u16 as f32 * max_off).clamp(0., max_off) } else { 0. };
        return (!in_vp(top + seg_y, top + seg_y + line_h)).then_some((seg_y - pad).clamp(0., max_off));
    }
    let est_y = if wrap && vp_h > 0. && vp_w > 0. { (col / (vp_w / char_w).floor().max(1.)).floor() * line_h } else { 0. };
    Some(if est_y + line_h > vp_h && vp_h > 0. { (est_y - pad).max(0.) } else { 0. })
}

pub fn clamp_scroll_x(x: f32, max_cols: usize, char_w: f32, viewport_w: f32) -> f32 {
    x.clamp(0., (max_cols as f32 * char_w + 24. - viewport_w.max(0.)).max(0.))
}

pub fn reveal_scroll_x(current_x: f32, viewport_w: f32, start_u16: u32, end_u16: u32, char_w: f32, max_cols: usize) -> f32 {
    if viewport_w <= 0. { return 0.; }
    let (s, e, margin) = (start_u16 as f32 * char_w, end_u16.max(start_u16 + 1) as f32 * char_w, (char_w * 4.).min(viewport_w * 0.2));
    let desired = if s >= current_x && e <= current_x + viewport_w { current_x } else if s < current_x || (e - s) >= viewport_w { s - margin } else { e + margin - viewport_w };
    clamp_scroll_x(desired, max_cols, char_w, viewport_w)
}

fn max_display_cols<'a>(lines: impl Iterator<Item = &'a str>) -> usize {
    lines.map(|l| l.chars().count().min(MAX_DISPLAY_UTF16 + 24)).max().unwrap_or(0)
}

fn digit_count(n: usize) -> usize { if n == 0 { 1 } else { (n.ilog10() as usize) + 1 } }

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::{code_view::utf16_range_to_bytes, diff_gutter_marks, highlight_code};

    #[test]
    fn truncated_rust_file_keeps_language_and_status_tag() {
        let mut m = CodeViewModel::default();
        let job = m.open_file("/proj/src/lib.rs".into(), "fn main() {}\n".into(), Some("rust".into()), true, false)
            .expect("rust should trigger highlight job");
        assert_eq!((job.language, m.language_label().as_str(), m.status_tag(), m.wrap, m.line_count()),
            (CodeLanguage::Rust, "Rust", Some("Truncated at 512 KB"), false, 2));
        let hl = Arc::new(highlight_code((*job.text).clone(), Some(job.language)));
        assert_eq!(hl.engine, CodeHighlightEngine::TreeSitter);
        assert!(m.apply_highlight(job.rev, hl));
    }

    #[test]
    fn stale_highlight_and_gutter_revisions_are_dropped() {
        let mut m = CodeViewModel::default();
        let job1 = m.open_file("/a.rs".into(), "fn a() {}".into(), None, false, false).unwrap();
        let job2 = m.open_file("/b.py".into(), "def b():\n    pass".into(), None, false, false).unwrap();
        assert_ne!(job1.rev, job2.rev);

        let hl1 = Arc::new(highlight_code((*job1.text).clone(), Some(job1.language)));
        assert!(!m.apply_highlight(job1.rev, hl1), "stale highlight must be dropped");
        assert!(!m.apply_gutter(job1.rev, &[DiffGutterMark { line: 0, kind: DiffGutterKind::Added }]));
        assert_eq!(m.line_count(), 2);

        let hl2 = Arc::new(highlight_code((*job2.text).clone(), Some(job2.language)));
        assert!(m.apply_highlight(job2.rev, hl2));
        assert!(m.apply_gutter(job2.rev, &[DiffGutterMark { line: 1, kind: DiffGutterKind::Modified }]));
        let CodeDocKind::File { gutter, .. } = &m.kind else { panic!("file") };
        assert_eq!(gutter, &[None, Some(DiffGutterKind::Modified)]);
    }

    #[test]
    fn find_case_wrap_around_multi_match_per_line_and_cap_label() {
        let mut m = CodeViewModel::default();
        m.open_file("/a.txt".into(), "Foo foo FOO\nbar foo".into(), None, false, false);

        let first = m.set_find_query("foo".into()).unwrap();
        assert_eq!((first.line, first.start, first.end), (0, 0, 3));
        assert_eq!(m.find_count_label(), "1/4");
        assert_eq!((m.matches_on_line(0).0.len(), m.matches_on_line(0).1), (3, Some(0)));

        assert_eq!(m.step_find(true).unwrap().start, 4);
        assert_eq!(m.step_find(true).unwrap().start, 8);
        assert_eq!(m.step_find(true).unwrap().line, 1);
        assert_eq!(m.find_count_label(), "4/4");
        assert_eq!(m.step_find(true).unwrap(), first);
        assert_eq!(m.step_find(false).unwrap().line, 1);

        let cs = m.toggle_find_case().unwrap();
        assert_eq!((cs.line, cs.start, m.find_count_label().as_str()), (0, 4, "1/2"));

        m.open_file("/big.txt".into(), "a".repeat(MAX_FIND_MATCHES + 50), None, false, false);
        m.set_find_query("a".into());
        assert_eq!(m.find_count_label(), "1/10,000+");
    }

    #[test]
    fn go_to_line_validates_clamps_and_rejects_diff_mode() {
        let mut m = CodeViewModel::default();
        m.open_file("/a.rs".into(), "one\ntwo\nthree".into(), None, false, false);
        assert_eq!(m.parse_go_to_line("1"), Ok(0));
        assert_eq!((m.goto_highlight, m.goto_error.as_deref()), (Some(0), None));
        assert_eq!(m.parse_go_to_line(" 3 "), Ok(2));
        for bad in ["0", "4", "-1", "abc", "", "99999999999999999999999"] {
            assert!(m.parse_go_to_line(bad).is_err(), "expected err for {bad:?}");
            assert!(m.goto_error.is_some());
        }
        m.open_diff("@@ -1 +1 @@\n-old\n+new\n".into());
        assert!(m.is_diff() && m.parse_go_to_line("1").is_err());
    }

    #[test]
    fn wrap_toggle_and_horizontal_reveal_math() {
        let mut m = CodeViewModel::default();
        m.open_file("/a.rs".into(), "x".repeat(200), None, false, false);
        assert!(!m.wrap);
        assert!(m.toggle_wrap());
        assert!(!m.toggle_wrap());

        let sx = reveal_scroll_x(0., 200., 100, 105, 7.5, 200);
        assert!(sx > 500. && 100. * 7.5 >= sx && 105. * 7.5 <= sx + 200.);
        assert_eq!(reveal_scroll_x(sx, 200., 100, 105, 7.5, 200), sx);
        assert_eq!(reveal_scroll_x(sx, 200., 2, 5, 7.5, 200), 0.);
    }

    #[test]
    fn gutter_mapping_drops_marks_past_eof_and_keeps_added_over_deleted() {
        let diff = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,3 +1,4 @@\n keep\n-old\n+mod\n+add\n-gone\n tail\n";
        let marks = diff_gutter_marks(diff.into());
        assert_eq!(
            gutter_for_lines(&marks, 4),
            vec![None, Some(DiffGutterKind::Modified), Some(DiffGutterKind::Added), Some(DiffGutterKind::Deleted)]
        );
        assert_eq!(gutter_for_lines(&marks, 2), vec![None, Some(DiffGutterKind::Modified)]);
    }

    #[test]
    fn diff_mode_parses_both_line_numbers_filters_headers_and_supports_find() {
        let diff = "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10,3 +10,3 @@\n keep\n-old_name\n+new_name\n tail\n";
        let mut m = CodeViewModel::default();
        m.open_diff(diff.into());
        assert_eq!((m.language_label().as_str(), m.raw_text.as_str()), ("Diff", diff));
        let CodeDocKind::Diff { rows, old_digits, new_digits } = &m.kind else { panic!("diff") };
        assert_eq!((*old_digits, *new_digits, rows[0].kind), (2, 2, DiffLineKind::Hunk));
        assert_eq!((rows[1].old_line, rows[1].new_line), (Some(10), Some(10)));
        assert_eq!((rows[2].old_line, rows[2].new_line), (Some(11), None));
        assert_eq!((rows[3].old_line, rows[3].new_line), (None, Some(11)));
        let hit = m.set_find_query("new_name".into()).unwrap();
        assert_eq!((hit.line, m.find_count_label().as_str()), (3, "1/1"));
    }

    #[test]
    fn display_cap_truncates_rendered_row_while_copy_and_find_use_full_text() {
        let long = format!("{}needle_tail", "a".repeat(MAX_DISPLAY_UTF16 + 25));
        let (shown, vis_u16, omitted) = display_line(&long);
        assert_eq!((vis_u16 as usize, omitted), (MAX_DISPLAY_UTF16, 25 + "needle_tail".len()));
        assert!(shown.ends_with("… 36 more chars"));

        let mut m = CodeViewModel::default();
        m.open_file("/bundle.min.js".into(), long.clone(), None, false, false);
        assert_eq!(*m.raw_text, long);
        let hit = m.set_find_query("needle_tail".into()).unwrap();
        assert_eq!(hit.start as usize, MAX_DISPLAY_UTF16 + 25);
        assert!(build_line_runs(&shown, &[], &[hit], Some(0), vis_u16).is_empty());
    }

    #[test]
    fn utf16_runs_with_emoji_and_find_overlay_match_core_byte_ranges() {
        let line = "let 🚀 = \"ok\";";
        let spans = vec![
            CodeSpan { start: 0, end: 3, kind: CodeTokenKind::Keyword },
            CodeSpan { start: 9, end: 13, kind: CodeTokenKind::String },
        ];
        let hit = CodeMatch { line: 0, start: 10, end: 12 };
        let runs = build_line_runs(line, &spans, &[hit], Some(0), line.encode_utf16().count() as u32);
        assert_eq!(runs[0].0, utf16_range_to_bytes(line, 0, 3));
        assert_eq!((&line[runs[0].0.clone()], runs[0].1), ("let", StyledRun { kind: CodeTokenKind::Keyword, find: None }));
        let active = runs.iter().find(|(_, s)| s.find == Some(FindHit::Active)).unwrap();
        assert_eq!(active.0, utf16_range_to_bytes(line, 10, 12));
        assert_eq!((&line[active.0.clone()], active.1.kind), ("ok", CodeTokenKind::String));
    }

    #[test]
    fn lossy_utf8_crlf_and_lines_beyond_highlight_cap_stay_delivered() {
        let mut m = CodeViewModel::default();
        m.open_file("/a.txt".into(), "first\r\nsecond\r\n".into(), None, false, true);
        assert_eq!(m.status_tag(), Some("Lossy UTF-8 · read-only"));
        let CodeDocKind::File { highlight, .. } = &m.kind else { panic!("file") };
        let texts: Vec<&str> = highlight.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, vec!["first", "second", ""]);

        // 5,005 lines: past core's 5,000-line highlight cap, all lines stay present and searchable.
        let mut big = "let x = 1;\n".repeat(5_004);
        big.push_str("tail_marker");
        let job = m.open_file("/big.rs".into(), big, None, false, false).unwrap();
        let hl = Arc::new(highlight_code((*job.text).clone(), Some(job.language)));
        assert!(m.apply_highlight(job.rev, hl));
        assert_eq!(m.line_count(), 5_005);
        let hit = m.set_find_query("tail_marker".into()).unwrap();
        assert_eq!(hit.line, 5_004);
    }

    #[test]
    fn reveal_row_offset_rejects_overdraw_and_reveals_wrapped_segments() {
        assert_eq!(reveal_row_offset(100., 500., 240., Some((120., 140.)), false, 0, 20, 7.5, 20.), None);
        assert_eq!(reveal_row_offset(100., 500., 240., Some((520., 540.)), false, 0, 20, 7.5, 20.), Some(0.));
        assert_eq!(reveal_row_offset(100., 500., 240., Some((490., 510.)), false, 0, 20, 7.5, 20.), Some(0.));
        assert_eq!(reveal_row_offset(100., 500., 240., Some((700., 760.)), true, 10, 96, 7.5, 20.), Some(0.));
        assert_eq!(reveal_row_offset(100., 500., 240., Some((100., 6100.)), true, 0, 9600, 7.5, 20.), None);
        let off = reveal_row_offset(100., 500., 240., Some((100., 6100.)), true, 4800, 9600, 7.5, 20.).unwrap();
        assert!(off > 2500. && off < 3100.);
        assert_eq!(reveal_row_offset(100., 500., 240., Some((100. - off, 6100. - off)), true, 4800, 9600, 7.5, 20.), None);
        assert!(reveal_row_offset(100., 500., 240., None, true, 4800, 9600, 7.5, 20.).unwrap() > 2500.);
    }

    #[test]
    fn active_match_hidden_flags_only_matches_beyond_display_cap() {
        let mut m = CodeViewModel::default();
        let line = format!("hit{}hit", "x".repeat(MAX_DISPLAY_UTF16 + 20));
        m.open_file("/bundle.min.js".into(), line, None, false, false);
        assert!(!m.active_match_hidden());
        m.set_find_query("hit".into());
        assert!(!m.active_match_hidden());
        m.step_find(true);
        assert!(m.active_match_hidden());
        m.step_find(true);
        assert!(!m.active_match_hidden());

        // Emoji straddling MAX_DISPLAY_UTF16 - 1 is omitted by display_line, so it also flags hidden.
        m.open_file("/emoji.txt".into(), format!("{}🚀", "a".repeat(MAX_DISPLAY_UTF16 - 1)), None, false, false);
        m.set_find_query("🚀".into());
        assert!(m.active_match_hidden());
    }
}
