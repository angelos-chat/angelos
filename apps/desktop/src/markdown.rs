//! CommonMark rendering for the virtualized transcript.

use std::ops::Range;

use crate::select::{self, At};
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Element, ElementId, FontStyle, FontWeight,
    GlobalElementId, HighlightStyle, InspectorElementId, LayoutId, Pixels, SharedString,
    StrikethroughStyle, UnderlineStyle, Window, div, prelude::*, px,
};
use hermes_core::{SyntaxTokenKind, highlight_syntax};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// Skip syntax highlighting above this size so oversized tool dumps or logs stay responsive.
const MAX_HIGHLIGHT_BYTES: usize = 64 * 1024;

/// A reply's reading text, its headings and its tables (README §1, desktop).
const BODY: (f32, f32) = (14.5, 23.);
const H1: (f32, f32) = (19., 25.5);
const H2: (f32, f32) = (16.5, 23.);
const H3: (f32, f32) = (14.5, 23.);
const TABLE: (f32, f32) = (13., 19.);
/// A list marker's hanging column, and how far each level of a list steps in.
const LIST_STEP: f32 = 20.;
/// A code block's body shows this much, then scrolls.
const CODE_MAX: f32 = 240.;

pub enum Block {
    Text(TextBlock),
    Code {
        language: SharedString,
        text: SharedString,
        /// Semantic spans computed once on parse so render only maps theme colors (dark-mode safe).
        spans: Vec<(Range<usize>, CodeSpanKind)>,
    },
    Rule,
    /// A pipe table; the first row is its header. Its columns' alignment (the `:---:` row).
    Table(Vec<Vec<TextBlock>>, Vec<Align>),
}

/// How a table column lines up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    /// Numbers: right, in figures of one width.
    End,
}

/// Semantic inline styling stored without baked theme colors so light/dark switches update cached
/// transcript blocks immediately.
#[derive(Clone, Copy, Default)]
struct InlineRun {
    strong: bool,
    emphasis: bool,
    strike: bool,
    link: bool,
    code: bool,
}

impl InlineRun {
    fn to_highlight_style(self) -> HighlightStyle {
        let mut style = HighlightStyle::default();
        if self.strong {
            style.font_weight = Some(FontWeight::SEMIBOLD);
        }
        if self.emphasis {
            style.font_style = Some(FontStyle::Italic);
        }
        if self.strike {
            style.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.),
                color: None,
            });
        }
        // No hue marks a link any more: it is the text's own ink, underlined.
        if self.link {
            style.color = Some(crate::theme::text().into());
            style.underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            });
        }
        // Inline code sits on CODE in the text's own ink; `TextBlock::code_ranges` sets it in
        // JetBrains Mono.
        if self.code {
            style.background_color = Some(crate::theme::code().into());
        }
        style
    }
}

#[derive(Clone, Copy)]
pub enum CodeSpanKind {
    DiffMeta,
    DiffAdded,
    DiffRemoved,
    DiffHunk,
    Keyword,
    String,
    Comment,
    Number,
}

#[derive(Default)]
pub struct TextBlock {
    text: String,
    runs: Vec<(Range<usize>, InlineRun)>,
    links: Vec<(Range<usize>, SharedString)>,
    heading: Option<HeadingLevel>,
    quote: bool,
    indent: usize,
    /// A list item's marker ("•", "3."), hung in its own column before the words.
    marker: Option<String>,
}

impl TextBlock {
    #[cfg(test)]
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    #[cfg(test)]
    pub(crate) fn marker(&self) -> Option<&str> {
        self.marker.as_deref()
    }

    /// Where inline code is, to set in JetBrains Mono.
    fn code_ranges(&self) -> Vec<Range<usize>> {
        self.runs
            .iter()
            .filter(|(_, run)| run.code)
            .map(|(range, _)| range.clone())
            .collect()
    }

    fn highlight_runs(&self) -> Vec<(Range<usize>, HighlightStyle)> {
        self.runs
            .iter()
            .map(|(range, run)| (range.clone(), run.to_highlight_style()))
            .collect()
    }
}

#[derive(Clone, Copy)]
enum Inline {
    Strong,
    Emphasis,
    Strike,
}

#[derive(Default)]
struct Document {
    blocks: Vec<Block>,
    paragraph: TextBlock,
    inline: Vec<Inline>,
    link: Option<(usize, SharedString, TagEnd)>,
    lists: Vec<Option<u64>>,
    /// The marker of the list item just begun, for its first paragraph.
    marker: Option<String>,
    quotes: usize,
    code: Option<(SharedString, String)>,
    table: Option<(Vec<Vec<TextBlock>>, Vec<Align>)>,
}

pub fn parse(source: &str) -> Vec<Block> {
    let mut doc = Document::default();
    for event in Parser::new_ext(
        source,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES,
    ) {
        match event {
            Event::Start(tag) => doc.start(tag),
            Event::End(tag) => doc.end(tag),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                if let Some((_, code)) = &mut doc.code {
                    code.push_str(&text);
                } else {
                    doc.push(&text, false);
                }
            }
            Event::Code(text) => doc.push(&text, true),
            // A single line break stays one, as the Swift app keeps it.
            Event::SoftBreak | Event::HardBreak => doc.push("\n", false),
            Event::Rule => {
                doc.flush();
                doc.blocks.push(Block::Rule);
            }
            _ => {}
        }
    }
    doc.flush();
    doc.blocks
}

impl Document {
    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Table(alignments) => {
                self.flush();
                let align = alignments
                    .iter()
                    .map(|alignment| match alignment {
                        Alignment::Right => Align::End,
                        Alignment::Center => Align::Center,
                        Alignment::Left | Alignment::None => Align::Start,
                    })
                    .collect();
                self.table = Some((Vec::new(), align));
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some((table, _)) = &mut self.table {
                    table.push(Vec::new());
                }
            }
            Tag::Heading { level, .. } => {
                self.flush();
                self.paragraph.heading = Some(level);
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").to_owned()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((language.into(), String::new()));
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.quotes += 1;
            }
            Tag::List(first) => {
                self.flush();
                self.lists.push(first);
            }
            Tag::Item => {
                self.flush();
                self.marker = Some(match self.lists.last_mut() {
                    Some(Some(number)) => {
                        let marker = format!("{number}.");
                        *number = number.saturating_add(1);
                        marker
                    }
                    _ => "•".into(),
                });
            }
            Tag::Strong => self.inline.push(Inline::Strong),
            Tag::Emphasis => self.inline.push(Inline::Emphasis),
            Tag::Strikethrough => self.inline.push(Inline::Strike),
            Tag::Image { dest_url, .. } if self.link.is_none() && matches!(
                crate::preview_model::classify_markdown_link(&dest_url),
                Some(crate::preview_model::MarkdownLinkKind::Preview {
                    provenance: crate::preview_model::PreviewProvenance::File, ..
                })
            ) => {
                self.link = Some((self.paragraph.text.len(), SharedString::from(dest_url.into_string()), TagEnd::Image));
            }
            Tag::Link { dest_url, .. } if markdown_link(&dest_url) => {
                self.link = Some((
                    self.paragraph.text.len(),
                    SharedString::from(dest_url.into_string()),
                    TagEnd::Link,
                ));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            // A cell is gathered as a paragraph of its own, so it keeps bold, code and links.
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.paragraph);
                if let Some(row) = self.table.as_mut().and_then(|(table, _)| table.last_mut()) {
                    row.push(cell);
                }
            }
            TagEnd::Table => {
                if let Some((table, align)) = self.table.take() {
                    self.blocks.push(Block::Table(table, align));
                }
            }
            TagEnd::Heading(_) | TagEnd::Paragraph | TagEnd::Item => self.flush(),
            TagEnd::CodeBlock => {
                if let Some((language, mut text)) = self.code.take() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    let spans = code_spans(&language, &text);
                    self.blocks.push(Block::Code {
                        language,
                        text: text.into(),
                        spans,
                    });
                }
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quotes = self.quotes.saturating_sub(1);
            }
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                self.inline.pop();
            }
            TagEnd::Link | TagEnd::Image => {
                if self.link.as_ref().is_some_and(|(_, _, end)| *end == tag)
                    && let Some((start, url, _)) = self.link.take()
                {
                    let end = self.paragraph.text.len();
                    if start < end {
                        self.paragraph.links.push((start..end, url));
                    }
                }
            }
            _ => {}
        }
    }

    fn push(&mut self, text: &str, code: bool) {
        if text.is_empty() {
            return;
        }
        let start = self.paragraph.text.len();
        self.paragraph.text.push_str(text);
        if !self.inline.is_empty() || self.link.is_some() || code {
            let mut run = InlineRun {
                link: self.link.is_some(),
                code,
                ..Default::default()
            };
            for mark in &self.inline {
                match mark {
                    Inline::Strong => run.strong = true,
                    Inline::Emphasis => run.emphasis = true,
                    Inline::Strike => run.strike = true,
                }
            }
            self.paragraph
                .runs
                .push((start..self.paragraph.text.len(), run));
        }
    }

    fn flush(&mut self) {
        if self.paragraph.text.is_empty() {
            return;
        }
        self.paragraph.quote = self.quotes > 0;
        self.paragraph.indent = self.lists.len();
        self.paragraph.marker = self.marker.take();
        self.blocks
            .push(Block::Text(std::mem::take(&mut self.paragraph)));
    }
}

fn markdown_link(url: &str) -> bool {
    crate::preview_model::classify_markdown_link(url).is_some()
}

pub fn render(block: &Block, at: At) -> AnyElement {
    render_with(block, at, None)
}

/// Which bytes of a paragraph's words are still fading in, and how visible each run is.
pub type Fade<'a> = &'a dyn Fn(&str) -> Vec<(Range<usize>, f32)>;

/// `render` for the end of a reply still streaming: the paragraph's newest words fade in as
/// `fade` says. Other kinds of block show as `render` draws them.
pub fn render_fading(block: &Block, at: At, fade: Fade) -> AnyElement {
    render_with(block, at, Some(fade))
}

/// `runs` with `fade`'s runs laid over them, each faded run dimmed to its visibility.
pub fn faded(
    runs: &[(Range<usize>, HighlightStyle)],
    fade: &[(Range<usize>, f32)],
) -> Vec<(Range<usize>, HighlightStyle)> {
    crate::motion::overlay_ranges(runs, fade, |under, visible| {
        let mut style = under.cloned().unwrap_or_default();
        if let Some(visible) = visible {
            style.fade_out = Some(1. - visible);
        }
        style
    })
}

fn render_with(block: &Block, at: At, fade: Option<Fade>) -> AnyElement {
    // Leaves room for a table's cells between this block and the next in reading order.
    let raw_part = at.block.1;
    let at = At {
        scope: at.scope,
        block: (at.block.0, crate::palette::markdown_block_part(raw_part)),
    };
    match block {
        Block::Table(rows, align) => table(rows, align, raw_part, at),
        Block::Text(block) => {
            let runs = match fade {
                Some(fade) => faded(&block.highlight_runs(), &fade(&block.text)),
                None => block.highlight_runs(),
            };
            let content = select::text_with_code(
                at,
                block.text.clone(),
                runs,
                block.code_ranges(),
                block.links.clone(),
            );
            // A list's marker hangs in its own MUTED column; the item's later paragraphs line
            // up with its words.
            let depth = block.indent as f32;
            let words = match &block.marker {
                Some(marker) => div()
                    .pl(px(LIST_STEP * (depth - 1.).max(0.)))
                    .flex()
                    .child(
                        div()
                            .w(px(LIST_STEP))
                            .flex_none()
                            .text_color(crate::theme::muted())
                            .child(crate::theme::tabular(marker.clone())),
                    )
                    .child(div().flex_1().min_w_0().child(content)),
                None => div().pl(px(LIST_STEP * depth)).child(content),
            };
            div()
                .text_size(px(BODY.0))
                .line_height(px(BODY.1))
                // A quote: a 3 px ACCENT_LINE bar and MUTED words, no fill (a fill reads as a card).
                .when(block.quote, |quote| {
                    quote
                        .border_l(px(3.))
                        .border_color(crate::theme::accent_line())
                        .pl(px(12.))
                        .text_color(crate::theme::muted())
                })
                .when_some(block.heading, |text, level| {
                    let (size, line) = match level {
                        HeadingLevel::H1 => H1,
                        HeadingLevel::H2 => H2,
                        _ => H3,
                    };
                    text.pt(px(2.))
                        .text_size(px(size))
                        .line_height(px(line))
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .child(words)
                .into_any_element()
        }
        Block::Code {
            language,
            text,
            spans,
        } => code_block_with_runs(
            ("code", at.block.0 * 1000 + at.block.1),
            language.clone(),
            text.clone(),
            text.clone(),
            code_runs_from_spans(spans),
            at,
        ),
        Block::Rule => div()
            .border_b_1()
            .border_color(crate::theme::border())
            .my_1()
            .into_any_element(),
    }
}

/// A short piece of formatted text inside a card. Cards in one row pass different parts.
pub fn prose(source: &str, at: At) -> gpui::Div {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2()
        .children(parse(source).iter().enumerate().map(|(part, block)| {
            render(
                block,
                At {
                    scope: at.scope.clone(),
                    block: (at.block.0, at.block.1 * 100 + part),
                },
            )
        }))
}

/// A table in a BORDER r12 frame: the header row on SURFACE_ALT in SemiBold, rules between rows
/// only, each column lined up as its `:---:` row says (numbers right, in figures of one width).
/// Its columns are laid out as on the phones (`hermes_core::design::table`): a table that fits
/// fills the column; a wider one is squeezed to it and its cells wrap, a word taking at most 45%
/// of the width; only when the columns' words alone don't fit does it scroll sideways inside its
/// frame.
fn table(rows: &[Vec<TextBlock>], align: &[Align], raw_part: usize, at: At) -> AnyElement {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    // Selection keys stay in reading order (row by row) whatever the layout.
    let place = |row: usize, column: usize| {
        1 + rows[..row].iter().map(Vec::len).sum::<usize>() + column
    };
    let cells = rows
        .iter()
        .enumerate()
        .map(|(row, cells)| {
            (0..columns)
                .map(|column| {
                    let cell = cells.get(column)?;
                    Some(TableCell {
                        at: At {
                            scope: at.scope.clone(),
                            block: (
                                at.block.0,
                                crate::palette::markdown_table_cell_part(
                                    raw_part,
                                    place(row, column),
                                ),
                            ),
                        },
                        text: cell.text.clone().into(),
                        runs: cell.highlight_runs(),
                        links: cell.links.clone(),
                    })
                })
                .collect()
        })
        .collect();
    Table {
        id: at.block.0 * 1000 + raw_part,
        cells,
        align: (0..columns)
            .map(|column| align.get(column).copied().unwrap_or(Align::Start))
            .collect(),
    }
    .into_any_element()
}

/// A cell's side padding: 12 each side.
const CELL_PAD: f32 = 12.;

struct TableCell {
    at: At,
    text: SharedString,
    runs: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, SharedString)>,
}

/// A table's rows, measured as they are laid out: the widths of a column's cells and words need
/// the window's fonts, which `render` has not.
struct Table {
    id: usize,
    /// Row by row, a place for every column; `None` where the row is short.
    cells: Vec<Vec<Option<TableCell>>>,
    align: Vec<Align>,
}

/// What `Table` laid out, kept until it is painted.
struct TableLayout {
    rows: AnyElement,
    /// The width the 45% cap on a word was taken from.
    assumed: f32,
    /// The widest word of any column, padding included: the cap matters only under it.
    widest_word: f32,
}

fn tabular_figures() -> gpui::FontFeatures {
    gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}

impl Table {
    /// Each column's widest word and widest cell on one line, padding included.
    fn measure(&self, window: &Window) -> (Vec<f64>, Vec<f64>) {
        let size = px(TABLE.0);
        let mut base = window.text_style();
        base.font_size = size.into();
        let (mut min, mut max) = (vec![0_f32; self.align.len()], vec![0_f32; self.align.len()]);
        for (row, cells) in self.cells.iter().enumerate() {
            for (column, cell) in cells.iter().enumerate() {
                let Some(cell) = cell.as_ref().filter(|cell| !cell.text.is_empty()) else {
                    continue;
                };
                let mut style = base.clone();
                if row == 0 {
                    style.font_weight = FontWeight::SEMIBOLD;
                }
                if self.align[column] == Align::End {
                    style.font_features = tabular_figures();
                }
                let runs = select::runs_with_code(&cell.text, &style, &cell.runs, &[]);
                // One line, whatever breaks the cell has: a break is as wide as a space here.
                let text: SharedString = if cell.text.contains('\n') {
                    cell.text.replace('\n', " ").into()
                } else {
                    cell.text.clone()
                };
                let line = window.text_system().layout_line(text.clone(), size, &runs, None);
                max[column] = max[column].max(f32::from(line.width));
                // Where each word starts and ends, from the glyphs in order.
                let mut glyphs = line.runs.iter().flat_map(|run| &run.glyphs).peekable();
                let mut x_at = |index: usize| {
                    while glyphs.next_if(|glyph| glyph.index < index).is_some() {}
                    glyphs.peek().map_or(line.width, |glyph| glyph.position.x)
                };
                let mut from = None;
                for (index, c) in text.char_indices().chain([(text.len(), ' ')]) {
                    match (from, c.is_whitespace()) {
                        (None, false) => from = Some(x_at(index)),
                        (Some(start), true) => {
                            min[column] = min[column].max(f32::from(x_at(index) - start));
                            from = None;
                        }
                        _ => {}
                    }
                }
            }
        }
        let padded = |widths: Vec<f32>| {
            widths
                .into_iter()
                // A point to spare, so rounding never breaks a word that just fits.
                .map(|width| f64::from(width.ceil() + 1. + CELL_PAD * 2.))
                .collect()
        };
        (padded(min), padded(max))
    }
}

impl Element for Table {
    type RequestLayoutState = TableLayout;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(("table-fit", self.id).into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, TableLayout) {
        // The width it had when last drawn; before that, the widest a reply's column gets.
        let fallback = f32::from(window.viewport_size().width).min(crate::theme::CONTENT_WIDTH);
        let assumed = match id {
            Some(id) => window.with_element_state::<f32, _>(id, |seen, _| {
                let seen = seen.unwrap_or(fallback);
                (seen, seen)
            }),
            None => fallback,
        };
        let (min, max) = self.measure(window);
        let widest_word = min.iter().copied().fold(0., f64::max) as f32;
        let terms = hermes_core::design::table::markdown_table_column_flex(
            &min,
            &max,
            f64::from(assumed),
        );
        // No row is narrower than its columns' words: past that the frame scrolls.
        let floor: f64 = terms.iter().map(|column| column.min).sum();
        let rows = std::mem::take(&mut self.cells)
            .into_iter()
            .enumerate()
            .map(|(row, cells)| {
                let cells = cells.into_iter().enumerate().map(|(column, cell)| {
                    let (alignment, terms) = (self.align[column], terms[column]);
                    div()
                        .flex_basis(px(terms.basis as f32))
                        .flex_grow(terms.grow as f32)
                        .flex_shrink(terms.shrink as f32)
                        .min_w(px(terms.min as f32))
                        .px(px(CELL_PAD))
                        .py(px(7.))
                        .flex()
                        .map(|cell| match alignment {
                            Align::Start => cell.justify_start(),
                            Align::Center => cell.justify_center().text_center(),
                            Align::End => cell
                                .justify_end()
                                .text_right()
                                .font_features(tabular_figures()),
                        })
                        // An empty cell keeps its row's height.
                        .when(cell.as_ref().is_none_or(|cell| cell.text.is_empty()), |cell| {
                            cell.child("\u{200b}")
                        })
                        // Narrower than its words on one line, the cell wraps them.
                        .children(cell.map(|cell| {
                            div().min_w_0().child(select::cell_text(
                                cell.at, cell.text, cell.runs, cell.links,
                            ))
                        }))
                });
                div()
                    .flex()
                    .min_w(px(floor as f32))
                    .when(row > 0, |row| row.border_t_1())
                    .border_color(crate::theme::border())
                    .when(row == 0, |row| {
                        row.bg(crate::theme::surface_alt())
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .children(cells.collect::<Vec<_>>())
            });
        let mut rows = div()
            .id(("table", self.id))
            .w_full()
            .min_w_0()
            .overflow_x_scroll()
            .rounded(px(12.))
            .border_1()
            .border_color(crate::theme::border())
            .text_size(px(TABLE.0))
            .line_height(px(TABLE.1))
            .children(rows.collect::<Vec<_>>())
            .into_any_element();
        let layout = rows.request_layout(window, cx);
        (
            layout,
            TableLayout {
                rows,
                assumed,
                widest_word,
            },
        )
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut TableLayout,
        window: &mut Window,
        cx: &mut App,
    ) {
        // The cells' room: the frame less its border.
        let width = (f32::from(bounds.size.width) - 2.).max(0.);
        if let Some(id) = id {
            window.with_element_state::<f32, _>(id, |_, _| ((), width));
        }
        // Laid out for another width, with a word the cap would break differently: once more.
        let cap = hermes_core::design::table::TABLE_MAX_WORD_FRACTION as f32;
        if (width - layout.assumed).abs() > 0.5
            && layout.widest_word > width.min(layout.assumed) * cap
        {
            window.request_animation_frame();
        }
        layout.rows.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        layout: &mut TableLayout,
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        layout.rows.paint(window, cx);
    }
}

pub fn code_block(
    id: impl Into<gpui::ElementId>,
    language: SharedString,
    text: SharedString,
    at: At,
) -> AnyElement {
    let runs = code_runs(&language, &text);
    code_block_with_runs(id, language, text.clone(), text, runs, at)
}

/// Copy, then "Copied" with its ✓ popping in for a moment: neutral TEXT, no tint.
pub fn copy_button(
    id: impl Into<gpui::ElementId>,
    key: SharedString,
    text: SharedString,
    labelled: bool,
) -> gpui::Stateful<gpui::Div> {
    let copied = crate::theme::is_copied(&key);
    let label = if copied { "Copied" } else { "Copy" };
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.border_2().border_color(crate::theme::accent()))
        .cursor_pointer()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .gap(px(5.))
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(if copied {
            crate::theme::text()
        } else {
            crate::theme::muted()
        })
        .hover(|button| button.bg(crate::theme::hover()).text_color(crate::theme::text()))
        .child(if copied {
            crate::theme::pop_in(
                crate::theme::icon("check", 12., crate::theme::text()),
                SharedString::from(format!("{key}/copied")),
                crate::theme::QUICK,
            )
            .into_any_element()
        } else {
            crate::theme::icon("copy", 13., crate::theme::muted()).into_any_element()
        })
        .when(labelled, |button| button.child(label))
        .on_click(move |_, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            crate::theme::mark_copied(key.clone(), window, cx);
        })
}

/// A code block: SURFACE_ALT in a BORDER r12 frame; a header with its language ("text" when it
/// has none) and Copy, no divider; the body in JetBrains Mono, up to 240 high and then scrolling
/// both ways, always left to right.
fn code_block_with_runs(
    id: impl Into<gpui::ElementId>,
    language: SharedString,
    display: SharedString,
    copied: SharedString,
    runs: Vec<(Range<usize>, HighlightStyle)>,
    at: At,
) -> AnyElement {
    let copy_key: SharedString = format!("code-copy/{}/{}/{}", at.scope, at.block.0, at.block.1).into();
    let language = if language.trim().is_empty() {
        SharedString::from("text")
    } else {
        language
    };
    let id = id.into();
    div()
        .id(id.clone())
        .w_full()
        .min_w_0()
        .rounded(px(12.))
        .border_1()
        .border_color(crate::theme::border())
        .bg(crate::theme::surface_alt())
        .flex()
        .flex_col()
        .child(
            div()
                .pt(px(5.))
                .pr(px(6.))
                .pl(px(12.))
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(12.))
                .text_color(crate::theme::muted())
                .child(language)
                .child(copy_button("copy", copy_key, copied, true)),
        )
        .child(
            div()
                .id("code-body")
                .max_h(px(CODE_MAX))
                .overflow_scroll()
                .pt(px(2.))
                .px(px(12.))
                .pb(px(12.))
                .text_size(px(12.5))
                .line_height(px(20.))
                .font_family(crate::theme::FONT_MONO)
                .whitespace_nowrap()
                .child(select::text(at, display, runs, Vec::new())),
        )
        .into_any_element()
}

/// Computes semantic syntax/diff spans once per code block, capped at `MAX_HIGHLIGHT_BYTES`.
pub(crate) fn code_spans(language: &str, text: &str) -> Vec<(Range<usize>, CodeSpanKind)> {
    if text.len() > MAX_HIGHLIGHT_BYTES {
        return Vec::new();
    }
    let language = language.to_ascii_lowercase();
    // A review diff is headed by its path, so the words themselves also tell.
    let diff = matches!(language.as_str(), "diff" | "patch")
        || text.starts_with("diff --git ")
        || text.starts_with("@@ ")
        || (text.starts_with("--- ") && text.contains("\n+++ "));
    let mut spans = Vec::new();
    let mut start = 0;
    if diff {
        for line in text.split('\n') {
            let kind = if line.starts_with("+++") || line.starts_with("---") {
                Some(CodeSpanKind::DiffMeta)
            } else if line.starts_with('+') {
                Some(CodeSpanKind::DiffAdded)
            } else if line.starts_with('-') {
                Some(CodeSpanKind::DiffRemoved)
            } else if line.starts_with("@@") {
                Some(CodeSpanKind::DiffHunk)
            } else {
                None
            };
            if let Some(kind) = kind
                && !line.is_empty()
            {
                spans.push((start..start + line.len(), kind));
            }
            start += line.len() + 1;
        }
        return spans;
    }
    let language = match language.as_str() {
        "rs" => "rust",
        "py" => "python",
        "js" | "ts" => "javascript",
        "sh" | "bash" | "zsh" => "shell",
        "yml" => "yaml",
        "rb" => "ruby",
        "kt" => "kotlin",
        "arguments" if text.starts_with('{') => "json",
        other => other,
    };
    for line in highlight_syntax(text.to_owned(), language.to_owned()) {
        for token in line {
            let kind = match token.kind {
                SyntaxTokenKind::Plain => None,
                SyntaxTokenKind::Keyword => Some(CodeSpanKind::Keyword),
                SyntaxTokenKind::String => Some(CodeSpanKind::String),
                SyntaxTokenKind::Comment => Some(CodeSpanKind::Comment),
                SyntaxTokenKind::Number => Some(CodeSpanKind::Number),
            };
            let end = start + token.text.len();
            if let Some(kind) = kind {
                spans.push((start..end, kind));
            }
            start = end;
        }
        // The line break the highlighter split on.
        start += 1;
    }
    spans
}

/// The colours of a block of code's spans (`code_spans`), for the theme now.
pub(crate) fn code_runs_for(spans: &[(Range<usize>, CodeSpanKind)]) -> Vec<(Range<usize>, HighlightStyle)> {
    code_runs_from_spans(spans)
}

fn code_runs_from_spans(spans: &[(Range<usize>, CodeSpanKind)]) -> Vec<(Range<usize>, HighlightStyle)> {
    use crate::theme;
    let style = |color: gpui::Rgba, background: Option<gpui::Rgba>| HighlightStyle {
        color: Some(color.into()),
        background_color: background.map(Into::into),
        ..Default::default()
    };
    spans
        .iter()
        .map(|(range, kind)| {
            let highlight = match kind {
                // A diff's words stay TEXT on its tints (MUTED on them fails AA in dark).
                CodeSpanKind::DiffMeta | CodeSpanKind::DiffHunk => style(theme::muted(), None),
                CodeSpanKind::DiffAdded => style(theme::text(), Some(theme::added())),
                CodeSpanKind::DiffRemoved => style(theme::text(), Some(theme::removed())),
                CodeSpanKind::Keyword => style(theme::keyword(), None),
                CodeSpanKind::String => style(theme::string(), None),
                CodeSpanKind::Comment => style(theme::muted(), None),
                CodeSpanKind::Number => style(theme::number(), None),
            };
            (range.clone(), highlight)
        })
        .collect()
}

/// Colours for a block of code: added and removed lines for a diff, else keywords, strings,
/// comments and numbers from the core's highlighter.
fn code_runs(language: &str, text: &str) -> Vec<(Range<usize>, HighlightStyle)> {
    code_runs_from_spans(&code_spans(language, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_end_only_closes_its_own_link() {
        for (input, label, url) in [
            ("[![icon](icon.png) Docs](https://example.com)", "icon Docs", "https://example.com"),
            ("![icon](icon.png)", "icon", "icon.png"),
        ] {
            let blocks = parse(input);
            let [Block::Text(block)] = &blocks[..] else { panic!("one paragraph") };
            assert_eq!(block.text, label);
            assert_eq!(block.links, vec![(0..label.len(), SharedString::from(url))]);
        }
    }

    #[test]
    fn single_line_breaks_are_kept() {
        let blocks = parse("Checking **flags**\nthen the tests");
        let [Block::Text(block)] = &blocks[..] else {
            panic!("one paragraph");
        };
        assert_eq!(block.text, "Checking flags\nthen the tests");
    }

    #[test]
    fn code_runs_cover_diff_lines_and_tokens_by_byte() {
        let diff = "@@ -1 +1 @@\n-olá\n+hello";
        let ranges: Vec<_> = code_runs("Diff", diff)
            .iter()
            .map(|(range, _)| &diff[range.clone()])
            .collect();
        assert_eq!(ranges, ["@@ -1 +1 @@", "-olá", "+hello"]);

        let code = "let a = \"é\"; // note\nreturn 12";
        let ranges: Vec<_> = code_runs("rs", code)
            .iter()
            .map(|(range, _)| &code[range.clone()])
            .collect();
        assert_eq!(ranges, ["let", "\"é\"", "// note", "return", "12"]);
    }

    #[test]
    fn a_pipe_table_keeps_its_rows_cells_and_styles() {
        let blocks = parse("before\n\n| a | b |\n|---|---|\n| **one** | `two` |\n\nafter");
        let [Block::Text(before), Block::Table(rows, align), Block::Text(after)] = &blocks[..] else {
            panic!("three blocks");
        };
        assert_eq!(
            (before.text.as_str(), after.text.as_str()),
            ("before", "after")
        );
        let words: Vec<Vec<&str>> = rows
            .iter()
            .map(|row| row.iter().map(|cell| cell.text.as_str()).collect())
            .collect();
        assert_eq!(words, [["a", "b"], ["one", "two"]]);
        assert_eq!(rows[1][0].runs.len(), 1);
        assert_eq!(align, &[Align::Start, Align::Start]);
    }

    #[test]
    fn columns_keep_their_alignment_and_inline_code_its_place() {
        let blocks = parse("| Band | Busy |\n|:-----|-----:|\n| `5 GHz` | 18% |");
        let [Block::Table(rows, align)] = &blocks[..] else {
            panic!("one table");
        };
        assert_eq!(align, &[Align::Start, Align::End]);
        assert_eq!(rows[1][0].code_ranges(), [0..5]);
    }

    #[test]
    fn list_markers_hang_apart_from_the_words() {
        let blocks = parse("- first\n- second\n\n1. one\n2. two\n   - inner");
        let items: Vec<(Option<&str>, &str, usize)> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Text(block) => Some((block.marker(), block.text(), block.indent)),
                _ => None,
            })
            .collect();
        assert_eq!(
            items,
            [
                (Some("•"), "first", 1),
                (Some("•"), "second", 1),
                (Some("1."), "one", 1),
                (Some("2."), "two", 1),
                (Some("•"), "inner", 2),
            ]
        );
    }
}
