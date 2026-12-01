//! A chapter as a column of laid-out blocks: where each line of each paragraph starts, and how
//! tall everything is. Pages are windows onto this column, so every height is a whole number
//! of lines and a page never cuts through one.

use super::lines::{Breaker, Face, Line, faces};
use crate::book::html::Align;
use crate::book::{Block, Book, Kind};
use hyphenation::{Hyphenator, Language, Load, Standard};
use rune::{Family, TextStyle};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::OnceLock;

/// The type a book is set in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Type {
    pub family: &'static str,
    pub size: f32,
    /// Line height, a whole number of points.
    pub line: f32,
    /// Width of the text column.
    pub column: f32,
    pub justify: bool,
    /// Height of a page's text in the paged layout; 0 where the text scrolls.
    pub page: f32,
    /// The tallest a picture may be drawn, so that all of it is in view at once.
    pub tallest: f32,
}

impl Type {
    pub fn caption(&self) -> TextStyle {
        self.small().body()
    }

    pub fn body(&self) -> TextStyle {
        TextStyle { line_height: self.line, ..TextStyle::new(self.size, 400.0) }.family(Family::Named(self.family))
    }

    fn face(&self, face: Face) -> TextStyle {
        let body = self.body();
        match face {
            Face::Regular => body,
            Face::Italic => body.italic(),
            Face::Bold => TextStyle { weight: 700.0, ..body },
            Face::BoldItalic => TextStyle { weight: 700.0, ..body }.italic(),
            Face::Caps => TextStyle { size: self.caps(), ..body },
        }
    }

    /// The size of the small capitals that open a chapter: 14 beside 18.
    pub fn caps(&self) -> f32 {
        (self.size * 14.0 / 18.0).round()
    }

    pub fn indent(&self) -> f32 {
        self.size * 1.5
    }

    /// A chapter's title, and the room one line of it takes: 44 on 48 beside 18.
    pub fn title(&self) -> TextStyle {
        let size = (self.size * 44.0 / 18.0).round();
        TextStyle { line_height: (size * 48.0 / 44.0).round(), tracking: size * -0.02, ..TextStyle::new(size, 500.0) }.family(Family::Named(self.family))
    }

    /// The type of a caption: four fifths of the text's, on tighter lines.
    fn small(&self) -> Type {
        Type { size: (self.size * 0.8).round(), line: (self.line * 0.8).round(), ..*self }
    }

    pub fn heading(&self) -> TextStyle {
        TextStyle { line_height: self.line, ..TextStyle::new((self.size * 1.15).round(), 600.0) }.family(Family::Named(self.family))
    }
}

pub const LABEL_LINE: f32 = 16.0;
pub const LABEL_GAP: f32 = 10.0;
pub const TITLE_FOOT: f32 = 38.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// The head of a chapter: a small label over a large title.
    Opening { label: String, title: String },
    /// A heading inside a chapter, with one empty line over it.
    Heading,
    Text { quote: bool },
    /// An empty line between scenes.
    Gap,
    /// A picture at the size it is drawn, by the name the book's file knows it by.
    Picture { name: String, width: f32, height: f32 },
}

#[derive(Clone, Debug)]
pub struct Laid {
    pub shape: Shape,
    /// The block's text as Rune draws it: it can only wrap where the lines end.
    pub display: String,
    /// Ranges of `display` that are not in the regular face.
    pub spans: Vec<(Range<usize>, Face)>,
    /// Hyphens in `display` that the book does not have.
    pub hyphens: Vec<Range<usize>>,
    /// Pairs of matching offsets in the book's text and in `display`, in order.
    anchors: Vec<(usize, usize)>,
    /// Where each line starts in the book's text.
    pub lines: Vec<usize>,
    pub indent: f32,
    pub height: f32,
    pub align: Align,
    /// Set in the caption's smaller type.
    pub small: bool,
    /// Ranges of `display` that are links, each with where it leads: `to:3:17` for chapter 3,
    /// block 17, or `web:` and an address.
    pub links: Vec<(Range<usize>, String)>,
}

impl Laid {
    /// A block with no text of its own.
    fn bare(shape: Shape, height: f32) -> Laid {
        Laid { shape, display: String::new(), spans: Vec::new(), hyphens: Vec::new(), anchors: vec![(0, 0)], lines: vec![0], indent: 0.0, height, align: Align::Start, small: false, links: Vec::new() }
    }

    pub fn display_at(&self, source: usize) -> usize {
        let at = self.anchors.partition_point(|a| a.0 <= source).saturating_sub(1);
        let (from, to) = self.anchors.get(at).copied().unwrap_or_default();
        let limit = self.anchors.get(at + 1).map_or(self.display.len(), |next| next.1);
        (to + source.saturating_sub(from)).min(limit)
    }

    pub fn source_at(&self, display: usize) -> usize {
        let at = self.anchors.partition_point(|a| a.1 <= display).saturating_sub(1);
        let (from, to) = self.anchors.get(at).copied().unwrap_or_default();
        let limit = self.anchors.get(at + 1).map_or(usize::MAX, |next| next.0);
        (from + display.saturating_sub(to)).min(limit)
    }

    pub fn line_of(&self, source: usize) -> usize {
        self.lines.partition_point(|start| *start <= source).saturating_sub(1)
    }

    /// How far below the block's top the line holding `source` starts.
    pub fn line_top(&self, source: usize, line: f32) -> f32 {
        let lead = if self.shape == Shape::Heading { line } else { 0.0 };
        lead + self.line_of(source) as f32 * if self.small { (line * 0.8).round() } else { line }
    }
}

/// A chapter laid out: its blocks, and where each one starts in the column.
pub struct Column {
    pub blocks: Vec<Laid>,
    pub tops: Vec<f32>,
    pub height: f32,
}

impl Column {
    pub fn pages(&self, page: f32) -> usize {
        ((self.height / page).ceil() as usize).max(1)
    }

    /// The page that shows a point in the chapter.
    pub fn page_of(&self, block: usize, offset: usize, line: f32, page: f32) -> usize {
        let Some(laid) = self.blocks.get(block) else { return 0 };
        ((self.tops[block] + laid.line_top(offset, line) + 0.5) / page) as usize
    }

    /// The block and offset at the top of a page.
    pub fn at(&self, y: f32, line: f32) -> (usize, usize) {
        let block = self.tops.partition_point(|top| *top <= y + 0.5).saturating_sub(1);
        let Some(laid) = self.blocks.get(block) else { return (0, 0) };
        let lead = if laid.shape == Shape::Heading { line } else { 0.0 };
        let row = ((y - self.tops[block] - lead + 0.5) / line).max(0.0) as usize;
        (block, laid.lines.get(row.min(laid.lines.len().saturating_sub(1))).copied().unwrap_or(0))
    }
}

pub struct Flow {
    pub ty: Type,
    hyphenate: bool,
    /// The book indents its paragraphs; one that does not gets a line of space after each.
    indented: bool,
    /// Widths of words already measured, by the type they were set in: caption, heading or
    /// text, and the face.
    widths: HashMap<(bool, bool, Face), HashMap<String, f32>>,
    columns: Vec<Option<Rc<Column>>>,
}

fn dictionary() -> Option<&'static Standard> {
    static DICTIONARY: OnceLock<Option<Standard>> = OnceLock::new();
    DICTIONARY.get_or_init(|| Standard::from_embedded(Language::EnglishUS).ok()).as_ref()
}

impl Flow {
    pub fn new(ty: Type, book: &Book) -> Flow {
        let english = book.meta.language.is_empty() || book.meta.language.to_lowercase().starts_with("en");
        Flow { ty, hyphenate: ty.justify && english, indented: book.indented, widths: HashMap::new(), columns: vec![None; book.chapters.len()] }
    }

    pub fn laid(&self, chapter: usize) -> Option<Rc<Column>> {
        self.columns.get(chapter).cloned().flatten()
    }

    /// The chapter's column, laid out now if it was not yet. `size` gives a picture's width
    /// and height in pixels.
    pub fn column(&mut self, book: &Book, chapter: usize, size: &mut dyn FnMut(&str) -> Option<(f32, f32)>) -> Rc<Column> {
        if let Some(column) = self.laid(chapter) {
            return column;
        }
        let blocks: Vec<Laid> = book.chapters.get(chapter).map(|c| self.lay(&c.blocks, size)).unwrap_or_default();
        let mut tops = Vec::with_capacity(blocks.len());
        let mut height: f32 = 0.0;
        let page = self.ty.page;
        for laid in &blocks {
            // A page can cut a paragraph between two lines, but not a picture or a title.
            let whole = matches!(laid.shape, Shape::Picture { .. } | Shape::Opening { .. });
            let used = if page > 0.0 { height % page } else { 0.0 };
            if whole && used > 0.5 && used + laid.height > page + 0.5 {
                height += page - used;
            }
            tops.push(height);
            height += laid.height;
        }
        let column = Rc::new(Column { blocks, tops, height });
        if let Some(slot) = self.columns.get_mut(chapter) {
            *slot = Some(column.clone());
        }
        column
    }

    /// The first chapter not laid out yet.
    pub fn pending(&self) -> Option<usize> {
        self.columns.iter().position(Option::is_none)
    }

    fn lay(&mut self, blocks: &[Block], size: &mut dyn FnMut(&str) -> Option<(f32, f32)>) -> Vec<Laid> {
        let mut out: Vec<Laid> = Vec::with_capacity(blocks.len());
        for (i, block) in blocks.iter().enumerate() {
            // A paragraph that follows another is indented; one that opens a chapter or a scene is not.
            let after_text = out.last().is_some_and(|l| matches!(l.shape, Shape::Text { .. }));
            let opens = out.iter().rposition(|l| l.height > 0.0).is_some_and(|last| matches!(out[last].shape, Shape::Opening { .. }));
            let heading = |b: &Block| matches!(b.kind, Kind::Heading(_));
            let laid = match block.kind {
                // "Chapter 12" over the chapter's name, in two headings, is one opening.
                Kind::Heading(_) if i == 0 && !block.text.contains('\n') && blocks.get(1).is_some_and(heading) => self.opening(&format!("{}\n{}", block.text, blocks[1].text)),
                Kind::Heading(_) if i == 1 && !blocks[0].text.contains('\n') && heading(&blocks[0]) => Laid::bare(Shape::Gap, 0.0),
                Kind::Heading(_) if i == 0 => self.opening(&block.text),
                Kind::Heading(_) => self.text(block, Shape::Heading, 0.0, 0),
                Kind::Break => Laid::bare(Shape::Gap, self.ty.line),
                Kind::Image => {
                    let caption = blocks.get(i + 1).is_some_and(|next| next.small && next.align == Align::Center);
                    self.picture(block.image.as_deref().and_then(|name| Some((name, size(name)?))), block.wide, caption)
                }
                Kind::Quote => self.text(block, Shape::Text { quote: true }, 0.0, 0),
                Kind::Para => {
                    let indent = if self.indented && after_text && block.align == Align::Start { self.ty.indent() } else { 0.0 };
                    // A novel opens a chapter in small capitals; a book of headed points does not.
                    let novel = self.indented && block.marks.is_empty() && block.text.starts_with(|c: char| c.is_alphabetic() || matches!(c, '“' | '‘' | '"'));
                    self.text(block, Shape::Text { quote: false }, indent, if opens && novel { opening_words(&block.text) } else { 0 })
                }
            };
            out.push(laid);
        }
        // Where paragraphs follow each other with no space, a quotation and its source still
        // stand apart from the text before and after them. Small text has that space already.
        let quoted = |i: usize| blocks[i].kind == Kind::Quote || (i > 0 && blocks[i].align == Align::End && blocks[i - 1].kind == Kind::Quote);
        for i in 0..blocks.len().saturating_sub(1) {
            let text = |laid: &Laid| matches!(laid.shape, Shape::Text { .. });
            if self.indented && text(&out[i]) && text(&out[i + 1]) && !out[i].small && quoted(i) != quoted(i + 1) {
                out[i].height += self.space();
            }
        }
        out
    }

    /// The space that sets one block apart from the next. Pages keep every block on the grid
    /// of lines. A scroll has no grid to keep, and a smaller space reads better there.
    fn space(&self) -> f32 {
        if self.ty.page > 0.0 { self.ty.line } else { (self.ty.line * 0.6).round() }
    }

    fn opening(&mut self, text: &str) -> Laid {
        let (label, title) = match text.split_once('\n') {
            Some((label, title)) => (label.to_string(), title.replace('\n', " ")),
            None => (String::new(), text.to_string()),
        };
        let title_height = rune::text::measure(&title, &[], self.ty.title(), Some(self.ty.column)).1;
        let label_height = if label.is_empty() { 0.0 } else { LABEL_LINE + LABEL_GAP };
        let height = ((label_height + title_height + TITLE_FOOT) / self.ty.line).ceil() * self.ty.line;
        Laid::bare(Shape::Opening { label, title }, height)
    }

    /// A picture with a line of air over it, and one under it unless its caption follows. A
    /// large picture spans the column as a plate does in a printed book; a small one keeps its
    /// own size. One the file does not have takes no room.
    fn picture(&self, found: Option<(&str, (f32, f32))>, wide: bool, caption: bool) -> Laid {
        let ty = self.ty;
        let Some((name, (width, height))) = found.filter(|(_, (w, h))| *w >= 1.0 && *h >= 1.0) else { return Laid::bare(Shape::Gap, 0.0) };
        let air = if caption { ty.line } else { 2.0 * ty.line };
        let spans = wide || width >= ty.column * 0.5;
        let widest = if spans { ty.column / width } else { (ty.column / width).min(1.0) };
        // Stretched past twice its size a picture goes soft.
        let scale = widest.min((ty.tallest - air) / height).min(2.0);
        let (width, height) = ((width * scale).round(), (height * scale).round());
        Laid::bare(Shape::Picture { name: name.to_string(), width, height }, (height / ty.line).ceil() * ty.line + air)
    }

    fn text(&mut self, block: &Block, shape: Shape, indent: f32, caps: usize) -> Laid {
        let heading = shape == Shape::Heading;
        let small = block.small && !heading;
        let grid = self.ty.line;
        let ty = if small { self.ty.small() } else { self.ty };
        let width = ty.column - if shape == (Shape::Text { quote: true }) { 2.0 * ty.indent() } else { 0.0 };
        let faces = faces(&block.text, if heading { &[] } else { &block.marks }, caps);
        let widths = &mut self.widths;
        let mut measure = |piece: &str, face: Face| -> f32 {
            let known = widths.entry((small, heading, face)).or_default();
            if let Some(width) = known.get(piece) {
                return *width;
            }
            let style = if heading { ty.heading() } else { ty.face(face) };
            let set = |s: &str| rune::text::measure(s, &[], style, None).0;
            let width = match (piece, face) {
                // A lone space measures as nothing, so take it from between two letters.
                (" ", _) => set("n n") - set("nn"),
                (_, Face::Caps) => set(&piece.to_uppercase()),
                _ => set(piece),
            };
            known.insert(piece.to_string(), width);
            width
        };
        let none = |_: &str| Vec::new();
        let split = |word: &str| dictionary().map(|d| d.hyphenate(word).breaks).unwrap_or_default();
        // Rune fits a line to the column a hair differently, so leave it a point to spare.
        let mut breaker = Breaker { width: width - 1.0, indent, measure: &mut measure, hyphenate: if self.hyphenate && !heading { &split } else { &none } };
        let lines = breaker.lines(&block.text, &faces);
        let mut laid = compose(&block.text, &lines, caps);
        laid.spans = faces.iter().filter(|(_, face)| *face != Face::Regular).map(|(range, face)| (laid.display_at(range.start)..laid.display_at(range.end), *face)).collect();
        laid.links = block.links.iter().filter_map(|link| {
            let target = match link.to {
                Some((chapter, block)) => format!("to:{chapter}:{block}"),
                None if ["http://", "https://", "mailto:"].iter().any(|scheme| link.href.starts_with(scheme)) => format!("web:{}", link.href),
                None => return None,
            };
            Some((laid.display_at(link.range.start)..laid.display_at(link.range.end), target))
        }).collect();
        laid.indent = indent;
        laid.align = if heading { Align::Start } else { block.align };
        laid.small = small;
        let apart = if !self.indented && block.paragraph && !heading { self.space() } else { 0.0 };
        // A caption's lines are tighter than the text's, so it ends on the text's grid with a line of air.
        laid.height = if small { (lines.len() as f32 * ty.line / grid).ceil() * grid + grid } else { lines.len() as f32 * ty.line + if heading { ty.line } else { apart } };
        laid.shape = shape;
        laid
    }
}

/// How much of a chapter's first paragraph is set in small capitals: its first three words.
fn opening_words(text: &str) -> usize {
    let mut spaces = text.match_indices(' ').map(|(at, _)| at);
    spaces.nth(2).unwrap_or(text.len()).min(text.find('\n').unwrap_or(text.len()))
}

/// U+2060, which takes no room and lets no line end beside it.
pub const JOINER: char = '\u{2060}';

/// Writes the lines out as one string that wraps only where they end.
fn compose(text: &str, lines: &[Line], caps: usize) -> Laid {
    let mut display = String::with_capacity(text.len() + lines.len() * 2);
    let mut anchors = vec![(0, 0)];
    let mut hyphens = Vec::new();
    let mut note = |source: usize, shown: usize| {
        let (from, to) = anchors[anchors.len() - 1];
        if source - from != shown - to {
            anchors.push((source, shown));
        }
    };
    for (i, line) in lines.iter().enumerate() {
        note(line.range.start, display.len());
        for (at, c) in text[line.range.clone()].char_indices() {
            let source = line.range.start + at;
            let dash = matches!(c, '\u{2013}' | '\u{2014}');
            let inside = at > 0 && source + c.len_utf8() < line.range.end;
            // Rune may wrap before a dash and after a dash, a hyphen or a slash. Inside a line
            // a word joiner forbids it, so the line cannot end sooner than it was laid to.
            if dash && inside {
                display.push(JOINER);
            }
            match c {
                ' ' => display.push('\u{a0}'),
                c if source < caps => display.extend(c.to_uppercase()),
                c => display.push(c),
            }
            if (dash || matches!(c, '-' | '\u{2010}' | '/')) && inside {
                display.push(JOINER);
            }
            note(source + c.len_utf8(), display.len());
        }
        if line.hyphen {
            hyphens.push(display.len()..display.len() + 1);
            display.push('-');
        }
        if let Some(next) = lines.get(i + 1) {
            let between = &text[line.range.end..next.range.start];
            if between.contains('\n') {
                display.push('\n');
            } else if !between.is_empty() {
                display.push(' ');
            }
        }
    }
    Laid { display, hyphens, anchors, lines: lines.iter().map(|l| l.range.start).collect(), ..Laid::bare(Shape::Gap, 0.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_offsets_map_back_to_the_book() {
        let text = "like silent sentinels all";
        let lines = [Line { range: 0..15, hyphen: true }, Line { range: 15..25, hyphen: false }];
        let laid = compose(text, &lines, 4);
        assert_eq!(laid.display, "LIKE\u{a0}silent\u{a0}sen-tinels\u{a0}all");
        assert_eq!(laid.hyphens, [17..18]);
        assert_eq!(laid.lines, [0, 15]);
        // "silent" starts after one no-break space, which is a byte longer than a space.
        assert_eq!(laid.display_at(5), 6);
        assert_eq!(laid.source_at(6), 5);
        // "tinels" follows the added hyphen.
        assert_eq!(laid.display_at(15), 18);
        assert_eq!(laid.source_at(18), 15);
        assert_eq!(laid.source_at(17), 15);
        assert_eq!(laid.display_at(text.len()), laid.display.len());
        assert_eq!((laid.line_of(14), laid.line_of(15)), (0, 1));
    }

    #[test]
    fn a_dash_inside_a_line_cannot_end_it() {
        let text = "the Cenomanian-Turonian types—hard";
        let laid = compose(text, &[Line { range: 0..11, hyphen: true }, Line { range: 11..text.len(), hyphen: false }], 0);
        assert_eq!(laid.display, "the\u{a0}Cenoman-ian-\u{2060}Turonian\u{a0}types\u{2060}—\u{2060}hard");
        assert_eq!(laid.source_at(laid.display_at(15)), 15);
        assert_eq!(&text[15..], "Turonian types—hard");
    }

    #[test]
    fn a_space_between_lines_stays_a_space() {
        let laid = compose("one two\nthree", &[Line { range: 0..3, hyphen: false }, Line { range: 4..7, hyphen: false }, Line { range: 8..13, hyphen: false }], 0);
        assert_eq!(laid.display, "one two\nthree");
        assert_eq!(laid.display_at(8), 8);
    }

    #[test]
    fn the_opening_capitals_cover_three_words() {
        assert_eq!(opening_words("Call me Ishmael. Some years ago"), 16);
        assert_eq!(opening_words("Two words"), 9);
    }
}
