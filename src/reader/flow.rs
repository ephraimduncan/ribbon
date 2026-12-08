//! A chapter as a column of laid-out blocks: where each line of each paragraph starts, and how
//! tall everything is. Pages are windows onto this column, so every height is a whole number
//! of lines and a page never cuts through one.

use super::lines::{Breaker, Face, Line, faces};
use crate::book::html::Align;
use crate::book::{Block, Book, Chapter, Kind, Mark, label_of, numbers_a_part};
use hyphenation::{Hyphenator, Language, Load, Standard};
use rune::text::{Run, TextSystem};
use rune::{Family, TextStyle};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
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

    /// The room between the bullet or the number of a list item and its text.
    pub fn marker_gap(&self) -> f32 {
        (self.size * 0.4).round()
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
    /// The head of a chapter: a small label over a large title. One of the two can be empty.
    /// `italic` is the parts of the title that the book sets in italics, and `hang` is how
    /// far the lines after the first stand in.
    Opening { label: String, title: String, italic: Vec<Range<usize>>, hang: f32 },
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
    /// How far the first line stands in from the others. It stands out to the left of them
    /// where this is less than 0.
    pub indent: f32,
    /// The bullet or the number of a list item. It stands at the left of the first line, in
    /// the room that `hang` gives it, and is not in `display`.
    pub marker: String,
    /// Where a press on the marker leads, as a link in `links` does.
    pub marker_link: Option<String>,
    /// How far the lines stand in from the left: those of a list item, and those under the
    /// first line of a hanging indent.
    pub hang: f32,
    pub height: f32,
    /// How much of the height is empty room under the last line.
    pub air: f32,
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
        Laid { shape, display: String::new(), spans: Vec::new(), hyphens: Vec::new(), anchors: vec![(0, 0)], lines: vec![0], indent: 0.0, marker: String::new(), marker_link: None, hang: 0.0, height, air: 0.0, align: Align::Start, small: false, links: Vec::new() }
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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FaceKey {
    epoch: u64,
    family: &'static str,
    size: u32,
    weight: u32,
    italic: bool,
}

impl FaceKey {
    fn of(style: TextStyle, family: &'static str, epoch: u64) -> FaceKey {
        FaceKey { epoch, family, size: style.size.to_bits(), weight: style.weight.to_bits(), italic: style.italic }
    }
}

const ASCII_LO: u8 = 33;
const ASCII_HI: u8 = 126;
const ASCII_N: usize = (ASCII_HI - ASCII_LO + 1) as usize; // 94

/// Cached shaping metrics for one font face and size.
///
/// Pure-ASCII words without `'f'` (which triggers serif ligatures like `fi`, `fl`, `ffi`)
/// are measured by summing single-character advances and pairwise kerning adjustments — matching
/// Parley without per-word shaping. Words with `'f'` or non-ASCII text are batch-shaped once per
/// chapter and cached in `words`.
struct FontMetrics {
    style: TextStyle,
    space: f32,
    hyphen: f32,
    chars: [f32; ASCII_N],
    kerns: Box<[f32; ASCII_N * ASCII_N]>,
    words: HashMap<String, f32>,
}

impl FontMetrics {
    fn new(ts: &mut TextSystem, style: TextStyle) -> FontMetrics {
        // Measure all 94 printable ASCII glyphs, plus "n n" and "nn" (for space width) in one run.
        let mut singles = String::with_capacity(ASCII_N * 2 + 12);
        for b in ASCII_LO..=ASCII_HI {
            singles.push(b as char);
            singles.push(' ');
        }
        let nn_space_start = singles.len();
        singles.push_str("n n ");
        let nn_start = singles.len();
        singles.push_str("nn ");
        let rl = ts.run_layout(&Run::new(singles), style, 1.0);
        let mut chars = [0.0f32; ASCII_N];
        for i in 0..ASCII_N {
            let p = i * 2;
            chars[i] = rl.x(p + 1).unwrap_or(0.0) - rl.x(p).unwrap_or(0.0);
        }
        let w_n_n = rl.x(nn_space_start + 3).unwrap_or(0.0) - rl.x(nn_space_start).unwrap_or(0.0);
        let w_nn = rl.x(nn_start + 2).unwrap_or(0.0) - rl.x(nn_start).unwrap_or(0.0);
        let space = (w_n_n - w_nn).max(0.0);
        let hyphen = chars[(b'-' - ASCII_LO) as usize];
        FontMetrics { style, space, hyphen, chars, kerns: vec![f32::NAN; ASCII_N * ASCII_N].into_boxed_slice().try_into().unwrap(), words: HashMap::new() }
    }

    #[inline]
    fn is_plain_ascii(piece: &str) -> bool {
        !piece.is_empty() && piece.as_bytes().iter().all(|&b| (ASCII_LO..=ASCII_HI).contains(&b) && b != b'f')
    }

    fn prewarm_pairs(&mut self, ts: &mut TextSystem, pairs: &[(u8, u8)]) {
        if pairs.is_empty() {
            return;
        }
        let mut joined = String::with_capacity(pairs.len() * 3);
        let mut spots = Vec::with_capacity(pairs.len());
        for &(a, b) in pairs {
            let ai = (a - ASCII_LO) as usize;
            let bi = (b - ASCII_LO) as usize;
            let idx = ai * ASCII_N + bi;
            if !self.kerns[idx].is_nan() {
                continue;
            }
            // Mark as queued so duplicates in `pairs` are skipped.
            self.kerns[idx] = 0.0;
            let start = joined.len();
            joined.push(a as char);
            joined.push(b as char);
            let end = joined.len();
            joined.push(' ');
            spots.push((idx, ai, bi, start, end));
        }
        if spots.is_empty() {
            return;
        }
        let rl = ts.run_layout(&Run::new(joined), self.style, 1.0);
        for (idx, ai, bi, start, end) in spots {
            let w2 = rl.x(end).unwrap_or(0.0) - rl.x(start).unwrap_or(0.0);
            self.kerns[idx] = w2 - (self.chars[ai] + self.chars[bi]);
        }
    }

    fn prewarm_words(&mut self, ts: &mut TextSystem, words: &[&str]) {
        if words.is_empty() {
            return;
        }
        let mut joined = String::with_capacity(words.len() * 10);
        let mut spots: Vec<(&str, usize, usize)> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for &w in words {
            if w.is_empty() || self.words.contains_key(w) || !seen.insert(w) {
                continue;
            }
            if is_ltr_simple(w) {
                let start = joined.len();
                joined.push_str(w);
                let end = joined.len();
                joined.push(' ');
                spots.push((w, start, end));
            } else {
                let width = ts.measure(w, self.style, 1.0).0;
                self.words.insert(w.to_string(), width);
            }
        }
        if spots.is_empty() {
            return;
        }
        let rl = ts.run_layout(&Run::new(joined), self.style, 1.0);
        for (w, start, end) in spots {
            let width = rl.x(end).unwrap_or(0.0) - rl.x(start).unwrap_or(0.0);
            self.words.insert(w.to_string(), width);
        }
    }

    fn measure(&mut self, ts: &mut TextSystem, piece: &str) -> f32 {
        if piece == " " {
            return self.space;
        }
        if piece == "-" {
            return self.hyphen;
        }
        if piece.is_empty() {
            return 0.0;
        }
        if Self::is_plain_ascii(piece) {
            let bytes = piece.as_bytes();
            let first = (bytes[0] - ASCII_LO) as usize;
            let mut sum = self.chars[first];
            let mut prev = first;
            for &b in &bytes[1..] {
                let cur = (b - ASCII_LO) as usize;
                sum += self.chars[cur];
                let idx = prev * ASCII_N + cur;
                let mut k = self.kerns[idx];
                if k.is_nan() {
                    let pair = [prev as u8 + ASCII_LO, b, b' '];
                    let s = std::str::from_utf8(&pair).unwrap_or("");
                    let rl = ts.run_layout(&Run::new(s.to_string()), self.style, 1.0);
                    let w2 = rl.x(2).unwrap_or(self.chars[prev] + self.chars[cur]);
                    k = w2 - (self.chars[prev] + self.chars[cur]);
                    self.kerns[idx] = k;
                }
                sum += k;
                prev = cur;
            }
            return sum;
        }
        if let Some(&width) = self.words.get(piece) {
            return width;
        }
        let width = if is_ltr_simple(piece) {
            let mut buf = String::with_capacity(piece.len() + 1);
            buf.push_str(piece);
            buf.push(' ');
            let rl = ts.run_layout(&Run::new(buf), self.style, 1.0);
            rl.x(piece.len()).unwrap_or_else(|| ts.measure(piece, self.style, 1.0).0)
        } else {
            ts.measure(piece, self.style, 1.0).0
        };
        self.words.insert(piece.to_string(), width);
        width
    }
}

/// True when `s` contains no right-to-left scripts or bidi control characters, so its glyphs lay out
/// left-to-right inside a batched `RunLayout`.
fn is_ltr_simple(s: &str) -> bool {
    if s.is_ascii() {
        return true;
    }
    !s.chars().any(|c| {
        let u = c as u32;
        (0x0590..=0x08FF).contains(&u) || (0x200E..=0x206F).contains(&u) || (0xFB1D..=0xFEFF).contains(&u)
    })
}

struct SharedCache {
    ts: TextSystem,
    fonts: HashMap<FaceKey, FontMetrics>,
    hyphens: HashMap<String, Vec<usize>>,
}

impl Default for SharedCache {
    fn default() -> SharedCache {
        SharedCache { ts: TextSystem::default(), fonts: HashMap::new(), hyphens: HashMap::new() }
    }
}

thread_local! {
    static CACHE: RefCell<SharedCache> = RefCell::new(SharedCache::default());
}

pub struct Flow {
    pub ty: Type,
    hyphenate: bool,
    /// The book indents its paragraphs; one that does not gets a line of space after each.
    indented: bool,
    columns: Vec<Option<Rc<Column>>>,
    next_pending: usize,
    /// Total text bytes of each chapter, for O(1) page-count estimates before layout.
    chapter_bytes: Vec<usize>,
    /// Prefix sums of page counts per chapter for `cached_page_height` (empty when dirty).
    page_prefix: Vec<usize>,
    cached_page_height: f32,
}

fn dictionary() -> Option<&'static Standard> {
    static DICTIONARY: OnceLock<Option<Standard>> = OnceLock::new();
    DICTIONARY.get_or_init(|| Standard::from_embedded(Language::EnglishUS).ok()).as_ref()
}

impl Flow {
    pub fn new(ty: Type, book: &Book) -> Flow {
        let english = book.meta.language.is_empty() || book.meta.language.to_lowercase().starts_with("en");
        let chapter_bytes = book.chapters.iter().map(|c| c.blocks.iter().map(|b| b.text.len()).sum()).collect();
        Flow {
            ty,
            hyphenate: ty.justify && english,
            indented: book.indented,
            columns: vec![None; book.chapters.len()],
            next_pending: 0,
            chapter_bytes,
            page_prefix: Vec::new(),
            cached_page_height: 0.0,
        }
    }

    pub fn laid(&self, chapter: usize) -> Option<Rc<Column>> {
        self.columns.get(chapter).cloned().flatten()
    }

    /// The pages before `chapter`, and the pages in the whole book, using cached prefix sums.
    pub fn page_counts(&mut self, chapter: usize, column_width: f32, height: f32, font_size: f32) -> (usize, usize) {
        if self.page_prefix.is_empty() || self.cached_page_height != height {
            let per_page = (column_width * height / (font_size * font_size * 0.75)).max(200.0);
            self.page_prefix.clear();
            self.page_prefix.reserve(self.columns.len() + 1);
            let mut sum = 0usize;
            self.page_prefix.push(0);
            for (c, col) in self.columns.iter().enumerate() {
                let pages = match col {
                    Some(column) => column.pages(height),
                    None => ((self.chapter_bytes.get(c).copied().unwrap_or(0) as f32 / per_page).ceil() as usize).max(1),
                };
                sum += pages;
                self.page_prefix.push(sum);
            }
            self.cached_page_height = height;
        }
        let idx = chapter.min(self.columns.len());
        (self.page_prefix[idx], *self.page_prefix.last().unwrap_or(&0))
    }

    /// The chapter's column, laid out now if it was not yet. `size` gives a picture's width
    /// and height in pixels.
    pub fn column(&mut self, book: &Book, chapter: usize, size: &mut dyn FnMut(&str) -> Option<(f32, f32)>) -> Rc<Column> {
        if let Some(column) = self.laid(chapter) {
            return column;
        }
        let mut blocks: Vec<Laid> = book.chapters.get(chapter).map(|c| self.lay(&c.blocks, size)).unwrap_or_default();
        // A scroll shows such a label over the title it belongs to. Pages keep the page that
        // the book gives it.
        if self.ty.page == 0.0 && labels_next(book, chapter) {
            let label = &book.chapters[chapter].blocks[0];
            blocks[0] = self.opening(&label.text, "", label);
        }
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
            self.page_prefix.clear();
        }
        column
    }

    /// The first chapter not laid out yet.
    pub fn pending(&mut self) -> Option<usize> {
        while self.next_pending < self.columns.len() && self.columns[self.next_pending].is_some() {
            self.next_pending += 1;
        }
        (self.next_pending < self.columns.len()).then_some(self.next_pending)
    }

    fn prewarm_blocks(&self, blocks: &[Block]) {
        fn collect<'a>(
            ts: &mut TextSystem,
            fonts: &mut HashMap<FaceKey, FontMetrics>,
            by_key: &mut HashMap<FaceKey, (Vec<(u8, u8)>, Vec<&'a str>)>,
            family: &'static str,
            epoch: u64,
            style: TextStyle,
            slice: &'a str,
        ) {
            let key = FaceKey::of(style, family, epoch);
            let metrics = fonts.entry(key).or_insert_with(|| FontMetrics::new(ts, style));
            let entry = by_key.entry(key).or_default();
            for word in slice.split([' ', '\n']) {
                if word.is_empty() {
                    continue;
                }
                if FontMetrics::is_plain_ascii(word) {
                    for w in word.as_bytes().windows(2) {
                        let idx = (w[0] - ASCII_LO) as usize * ASCII_N + (w[1] - ASCII_LO) as usize;
                        if metrics.kerns[idx].is_nan() {
                            entry.0.push((w[0], w[1]));
                        }
                    }
                } else if !metrics.words.contains_key(word) {
                    entry.1.push(word);
                }
            }
        }

        let epoch = rune::text::font_epoch();
        let small_ty = self.ty.small();
        CACHE.with_borrow_mut(|cache| {
            let SharedCache { ts, fonts, .. } = cache;
            let mut by_key: HashMap<FaceKey, (Vec<(u8, u8)>, Vec<&str>)> = HashMap::new();
            for (i, block) in blocks.iter().enumerate() {
                match block.kind {
                    Kind::Heading(_) if i > 0 => collect(ts, fonts, &mut by_key, self.ty.family, epoch, self.ty.heading(), &block.text),
                    Kind::Para | Kind::Quote => {
                        let ty = if block.small { small_ty } else { self.ty };
                        if block.marks.is_empty() {
                            collect(ts, fonts, &mut by_key, ty.family, epoch, ty.body(), &block.text);
                        } else {
                            for (range, face) in faces(&block.text, &block.marks, 0) {
                                collect(ts, fonts, &mut by_key, ty.family, epoch, ty.face(face), &block.text[range]);
                            }
                        }
                    }
                    _ => {}
                }
            }
            for (key, (pairs, special)) in by_key {
                if let Some(metrics) = fonts.get_mut(&key) {
                    metrics.prewarm_pairs(ts, &pairs);
                    metrics.prewarm_words(ts, &special);
                }
            }
        });
    }

    fn lay(&mut self, blocks: &[Block], size: &mut dyn FnMut(&str) -> Option<(f32, f32)>) -> Vec<Laid> {
        self.prewarm_blocks(blocks);
        let hangs = self.hangs(blocks);
        // "Chapter 12" over the chapter's name, in two headings, is one opening. "Notes" over
        // "Chapter 1" is not: there the second heading starts a part of the chapter.
        let joined = match blocks {
            [label, title, ..] => matches!(label.kind, Kind::Heading(1..=5)) && matches!(title.kind, Kind::Heading(_)) && !label.text.contains('\n') && (numbers_a_part(&label.text) || !numbers_a_part(&title.text)),
            _ => false,
        };
        // A title page or a dedication has its text in the middle, and its headings stay there.
        let mut text = blocks.iter().filter(|block| matches!(block.kind, Kind::Para | Kind::Quote)).peekable();
        let middle = text.peek().is_some() && text.all(|block| block.align == Align::Center);
        let mut out: Vec<Laid> = Vec::with_capacity(blocks.len());
        for (i, block) in blocks.iter().enumerate() {
            // A paragraph that follows another is indented; one that opens a chapter or a scene is not.
            let after_text = out.last().is_some_and(|l| matches!(l.shape, Shape::Text { .. }));
            let opens = out.iter().rposition(|l| l.height > 0.0).is_some_and(|last| matches!(out[last].shape, Shape::Opening { .. }));
            let mut laid = match block.kind {
                Kind::Heading(_) if i == 0 && joined => self.opening(&block.text, &blocks[1].text, &blocks[1]),
                Kind::Heading(_) if i == 1 && joined => Laid::bare(Shape::Gap, 0.0),
                Kind::Heading(1..=5) if i == 0 => {
                    let (label, title) = label_of(&block.text);
                    self.opening(label, title, block)
                }
                Kind::Heading(_) => self.text(block, Shape::Heading, 0.0, 0, hangs[i]),
                // A rule under a heading is a part of the heading.
                Kind::Break if i > 0 && matches!(blocks[i - 1].kind, Kind::Heading(_)) => Laid::bare(Shape::Gap, 0.0),
                Kind::Break => Laid::bare(Shape::Gap, self.ty.line),
                Kind::Image => {
                    let caption = blocks.get(i + 1).is_some_and(|next| next.small && next.align == Align::Center);
                    self.picture(block.image.as_deref().and_then(|name| Some((name, size(name)?))), block.wide, caption)
                }
                Kind::Quote => self.text(block, Shape::Text { quote: true }, 0.0, 0, hangs[i]),
                Kind::Para => {
                    // An entry under a part in a list of contents stands in as the entries after it do.
                    let entry = i > 0 && matches!(blocks[i - 1].kind, Kind::Heading(_)) && linked(&blocks[i - 1]) && linked(block);
                    let indent = if self.indented && (after_text || entry) && block.align == Align::Start && !block.spaced && !block.unindented { self.ty.indent() } else { 0.0 };
                    // A novel opens a chapter in small capitals; a book of headed points does not.
                    let novel = self.indented && block.marks.is_empty() && block.marker == 0 && block.text.starts_with(|c: char| c.is_alphabetic() || matches!(c, '“' | '‘' | '"'));
                    // A line of three words is not where the text starts.
                    let caps = Some(opening_words(&block.text)).filter(|caps| opens && novel && *caps < block.text.len()).unwrap_or(0);
                    self.text(block, Shape::Text { quote: false }, indent, caps, hangs[i])
                }
            };
            if middle && matches!(block.kind, Kind::Heading(_)) {
                laid.align = block.align;
            }
            out.push(laid);
        }
        // Where paragraphs follow each other with no space, a quotation with its source and a
        // list still stand apart from the text before and after them. Small text has that
        // space already. Where paragraphs have space after them, the last item of a list has
        // none of its own.
        let quoted = |i: usize| blocks[i].kind == Kind::Quote || (i > 0 && blocks[i].align == Align::End && blocks[i - 1].kind == Kind::Quote);
        let apart = |i: usize| quoted(i) || hangs[i] > 0.0;
        for i in 0..blocks.len().saturating_sub(1) {
            let text = |laid: &Laid| matches!(laid.shape, Shape::Text { .. });
            let ends = if self.indented { apart(i) != apart(i + 1) } else { hangs[i] > 0.0 && hangs[i + 1] == 0.0 && !blocks[i].paragraph };
            if ends && text(&out[i]) && text(&out[i + 1]) && !out[i].small {
                out[i].height += self.space();
                out[i].air += self.space();
            }
        }
        // Where the book sets space over a block, the block before it ends with that space.
        for i in 1..blocks.len() {
            let before = matches!(out[i - 1].shape, Shape::Text { .. } | Shape::Heading);
            let short = self.space() - out[i - 1].air;
            if blocks[i].spaced && before && matches!(out[i].shape, Shape::Text { .. }) && short > 0.0 {
                out[i - 1].height += short;
                out[i - 1].air += short;
            }
        }
        out
    }

    /// How far each block's lines stand in from the left: a list item's as far as its marker
    /// asks, and those of a hanging indent as far as the book says. The items of one list
    /// stand in as far as its widest marker asks, so that their text starts at one place.
    fn hangs(&self, blocks: &[Block]) -> Vec<f32> {
        let item = |block: &Block| block.marker > 0 && matches!(block.kind, Kind::Para | Kind::Quote);
        let epoch = rune::text::font_epoch();
        let mut hangs: Vec<f32> = CACHE.with_borrow_mut(|cache| {
            let SharedCache { ts, fonts, .. } = cache;
            blocks.iter().map(|block| {
                let ty = if block.small { self.ty.small() } else { self.ty };
                if !item(block) {
                    return (block.hang * ty.size).min(ty.column / 3.0);
                }
                let metrics = fonts.entry(FaceKey::of(ty.body(), ty.family, epoch)).or_insert_with(|| FontMetrics::new(ts, ty.body()));
                metrics.measure(ts, block.text[..block.marker].trim_end()) + ty.marker_gap()
            }).collect()
        });
        let mut at = 0;
        for list in blocks.chunk_by(|a, b| item(a) == item(b)) {
            let hangs = &mut hangs[at..at + list.len()];
            if item(&list[0]) {
                hangs.fill(hangs.iter().copied().fold(0.0, f32::max));
            }
            at += list.len();
        }
        hangs
    }

    /// The space that sets one block apart from the next. Pages keep every block on the grid
    /// of lines. A scroll has no grid to keep, and a smaller space reads better there.
    fn space(&self) -> f32 {
        if self.ty.page > 0.0 { self.ty.line } else { (self.ty.line * 0.6).round() }
    }

    /// The head of a chapter. The title is the end of the text of `from`, and keeps the lines,
    /// the italics and the hanging indent that the book gives it. A label with no title is as
    /// tall as the label, so that the title in the next block stands under it.
    fn opening(&mut self, label: &str, title: &str, from: &Block) -> Laid {
        let (style, column) = (self.ty.title(), self.ty.column);
        let hang = (from.hang * style.size).min(column / 3.0);
        let label_height = if label.is_empty() { 0.0 } else { LABEL_LINE + LABEL_GAP };
        let height = if title.is_empty() {
            label_height
        } else {
            let title_height = CACHE.with_borrow_mut(|cache| cache.ts.layout_rich(title, &[], style, 1.0, Some(column - hang)).height());
            ((label_height + title_height + TITLE_FOOT) / self.ty.line).ceil() * self.ty.line
        };
        let start = from.text.len().saturating_sub(title.len());
        let italic = from.marks.iter().filter(|mark| mark.italic && mark.range.end > start).map(|mark| mark.range.start.max(start) - start..mark.range.end - start).collect();
        Laid::bare(Shape::Opening { label: label.to_string(), title: title.to_string(), italic, hang }, height)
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

    /// `hang` is how far the lines stand in from the left. A list item's marker stands in that
    /// room, and so does the start of the first line of a hanging indent.
    fn text(&mut self, block: &Block, shape: Shape, indent: f32, caps: usize, hang: f32) -> Laid {
        let heading = shape == Shape::Heading;
        let small = block.small && !heading;
        let grid = self.ty.line;
        let ty = if small { self.ty.small() } else { self.ty };
        let width = ty.column - hang - if shape == (Shape::Text { quote: true }) { 2.0 * ty.indent() } else { 0.0 };
        let skip = if hang > 0.0 && !heading { block.marker } else { 0 };
        let indent = if hang > 0.0 { if skip > 0 { 0.0 } else { -hang } } else { indent };
        // A heading is in one weight, and keeps the italics of a title in it.
        let italics: Vec<Mark> = block.marks.iter().filter(|mark| mark.italic && heading).map(|mark| Mark { bold: false, ..mark.clone() }).collect();
        let faces = faces(&block.text, if heading { &italics } else { &block.marks }, caps);
        let face = |face: Face| match (heading, face) {
            (true, Face::Italic) => ty.heading().italic(),
            (true, _) => ty.heading(),
            (false, face) => ty.face(face),
        };
        let epoch = rune::text::font_epoch();
        let do_hyphenate = self.hyphenate && !heading;
        let lines = CACHE.with_borrow_mut(|cache| {
            let SharedCache { ts, fonts, hyphens } = cache;
            let mut split = |word: &str, out: &mut Vec<usize>| {
                if !do_hyphenate {
                    return;
                }
                if let Some(cached) = hyphens.get(word) {
                    out.extend_from_slice(cached);
                    return;
                }
                let breaks = dictionary().map(|d| d.hyphenate(word).breaks).unwrap_or_default();
                out.extend_from_slice(&breaks);
                hyphens.insert(word.to_string(), breaks);
            };
            if faces.len() == 1 && faces[0].1 != Face::Caps {
                let style = face(faces[0].1);
                let key = FaceKey::of(style, ty.family, epoch);
                let metrics = fonts.entry(key).or_insert_with(|| FontMetrics::new(ts, style));
                let mut measure = |piece: &str, _: Face| -> f32 { metrics.measure(ts, piece) };
                let mut breaker = Breaker { width: width - 1.0, indent, skip, measure: &mut measure, hyphenate: &mut split };
                return breaker.lines(&block.text, &faces);
            }
            let mut measure = |piece: &str, of: Face| -> f32 {
                let style = face(of);
                let key = FaceKey::of(style, ty.family, epoch);
                let metrics = fonts.entry(key).or_insert_with(|| FontMetrics::new(ts, style));
                if of == Face::Caps {
                    let upper = piece.to_uppercase();
                    metrics.measure(ts, &upper)
                } else {
                    metrics.measure(ts, piece)
                }
            };
            // Rune fits a line to the column a hair differently, so leave it a point to spare.
            let mut breaker = Breaker { width: width - 1.0, indent, skip, measure: &mut measure, hyphenate: &mut split };
            breaker.lines(&block.text, &faces)
        });
        let mut laid = compose(&block.text, &lines, caps);
        laid.spans = faces.iter().filter(|(_, face)| *face != Face::Regular).map(|(range, face)| (laid.display_at(range.start)..laid.display_at(range.end), *face)).filter(|(range, _)| !range.is_empty()).collect();
        laid.marker = block.text[..skip].trim_end().to_string();
        laid.hang = hang;
        let links: Vec<(Range<usize>, String)> = block.links.iter().filter_map(|link| {
            let target = match link.to {
                Some((chapter, block)) => format!("to:{chapter}:{block}"),
                None if ["http://", "https://", "mailto:"].iter().any(|scheme| link.href.starts_with(scheme)) => format!("web:{}", link.href),
                None => return None,
            };
            Some((link.range.clone(), target))
        }).collect();
        laid.marker_link = links.iter().find(|(range, _)| range.start < skip).map(|(_, target)| target.clone());
        laid.links = links.into_iter().map(|(range, target)| (laid.display_at(range.start)..laid.display_at(range.end), target)).filter(|(range, _)| !range.is_empty()).collect();
        laid.indent = indent;
        laid.align = if heading { Align::Start } else { block.align };
        laid.small = small;
        let apart = if !self.indented && block.paragraph && !heading { self.space() } else { 0.0 };
        // A caption's lines are tighter than the text's, so it ends on the text's grid with a line of air.
        let inked = lines.len() as f32 * ty.line;
        laid.height = if small { (inked / grid).ceil() * grid + grid } else { inked + if heading { ty.line } else { apart } };
        laid.air = if heading { 0.0 } else { laid.height - inked };
        laid.shape = shape;
        laid
    }
}

/// The chapter is one line that numbers a part of the book, and the next chapter opens with
/// the part's title: "Chapter 1" in a file of its own.
pub fn labels_next(book: &Book, chapter: usize) -> bool {
    let heading = |block: &Block| matches!(block.kind, Kind::Heading(_));
    let alone = |chapter: &Chapter| matches!(chapter.blocks.as_slice(), [only] if heading(only) && numbers_a_part(&only.text));
    let (Some(this), Some(next)) = (book.chapters.get(chapter), book.chapters.get(chapter + 1)) else { return false };
    alone(this) && !alone(next) && next.blocks.first().is_some_and(heading)
}

/// The whole block is one link, as an entry in a list of contents is.
fn linked(block: &Block) -> bool {
    block.links.first().is_some_and(|link| link.range.start == 0) && block.links.last().is_some_and(|link| link.range.end == block.text.len())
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
    let mut display = String::with_capacity(text.len() + text.len() / 5 + lines.len() * 2);
    let mut anchors = Vec::with_capacity(text.len() / 6 + 2);
    anchors.push((0, 0));
    let mut hyphens = Vec::new();
    let mut note = |source: usize, shown: usize| {
        let (from, to) = anchors[anchors.len() - 1];
        if source - from != shown - to {
            anchors.push((source, shown));
        }
    };
    for (i, line) in lines.iter().enumerate() {
        note(line.range.start, display.len());
        let slice = &text[line.range.clone()];
        if line.range.start >= caps && slice.is_ascii() {
            // Fast path: bulk-copy runs between spaces, hyphens, and slashes.
            let bytes = slice.as_bytes();
            let len = bytes.len();
            let mut run_start = 0usize;
            for (at, &b) in bytes.iter().enumerate() {
                match b {
                    b' ' => {
                        if at > run_start {
                            display.push_str(&slice[run_start..at]);
                        }
                        display.push('\u{a0}');
                        note(line.range.start + at + 1, display.len());
                        run_start = at + 1;
                    }
                    b'-' | b'/' if at > 0 && at + 1 < len => {
                        display.push_str(&slice[run_start..=at]);
                        display.push(JOINER);
                        note(line.range.start + at + 1, display.len());
                        run_start = at + 1;
                    }
                    _ => {}
                }
            }
            if run_start < len {
                display.push_str(&slice[run_start..]);
            }
        } else {
            for (at, c) in slice.char_indices() {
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

    #[test]
    fn fast_font_metrics_match_full_text_shaping() {
        rune::text::add_font(include_bytes!("../../assets/fonts/Literata.ttf").to_vec());
        let style = TextStyle { line_height: 29.0, ..TextStyle::new(18.0, 400.0) }.family(Family::Named("Literata"));
        let mut ts = TextSystem::default();
        let mut metrics = FontMetrics::new(&mut ts, style);
        let samples = ["Ishmael,", "AVATAR", "Water", "fifty", "offline", "café", "—never", "sentinels", "To-day."];
        let pairs: Vec<(u8, u8)> = samples
            .iter()
            .filter(|w| FontMetrics::is_plain_ascii(w))
            .flat_map(|w| w.as_bytes().windows(2).map(|win| (win[0], win[1])))
            .collect();
        let special: Vec<&str> = samples.iter().copied().filter(|w| !FontMetrics::is_plain_ascii(w)).collect();
        metrics.prewarm_pairs(&mut ts, &pairs);
        metrics.prewarm_words(&mut ts, &special);
        for word in samples {
            let fast = metrics.measure(&mut ts, word);
            let exact = rune::text::measure(word, &[], style, None).0;
            assert!((fast - exact).abs() < 0.1, "{word:?}: fast={fast} exact={exact}");
        }
    }
}
