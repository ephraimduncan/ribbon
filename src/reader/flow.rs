use super::lines::{Breaker, Face, cuts_into, faces, has_break_dash};
#[cfg(test)]
use super::lines::Line;
use crate::book::html::Align;
use crate::book::{Block, Book, Chapter, Kind, Mark, label_of, numbers_a_part};
use crate::hash::{FastMap, FastSet};
use crate::library::db::Place;
use crate::theme::{face, small_caps, tracked};
use hyphenation::{Hyphenator, Language, Load, Standard};
use rune::text::{Run, Span, TextDir, TextInput, TextSystem};
use rune::{Family, TextStyle};
use std::cell::{OnceCell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Type {
    pub family: &'static str,
    pub size: f32,
    pub line: f32,
    pub column: f32,
    pub justify: bool,
    pub page: Option<f32>,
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
            Face::Bold => TextStyle { weight: 600.0, ..body },
            Face::BoldItalic => TextStyle { weight: 600.0, ..body }.italic(),
            Face::Caps => TextStyle { size: self.caps(), ..body },
        }
    }

    pub fn caps(&self) -> f32 {
        (self.size * 14.0 / 18.0).round()
    }

    pub fn indent(&self) -> f32 {
        self.size * 1.5
    }

    pub fn marker_gap(&self) -> f32 {
        (self.size * 0.4).round()
    }

    pub fn title(&self) -> TextStyle {
        let size = (self.size * 44.0 / 18.0).round();
        TextStyle { line_height: (size * 48.0 / 44.0).round(), tracking: size * -0.02, ..TextStyle::new(size, 500.0) }.family(Family::Named(self.family))
    }

    pub fn small(&self) -> Type {
        Type { size: (self.size * 0.8).round(), line: small_line(self.line), ..*self }
    }

    pub fn heading(&self) -> TextStyle {
        TextStyle { line_height: self.line, ..TextStyle::new((self.size * 1.15).round(), 600.0) }.family(Family::Named(self.family))
    }
}

fn small_line(line: f32) -> f32 {
    (line * 0.8).round()
}

pub fn label_style() -> TextStyle {
    small_caps(tracked(face(14.0, 400.0, 16.0), 0.06))
}

pub const LABEL_GAP: f32 = 10.0;
pub const TITLE_FOOT: f32 = 38.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Opening { label: String, title: String, italic: Vec<Range<usize>>, struck: Vec<Range<usize>>, hang: f32 },
    Heading,
    Text { quote: bool },
    Gap,
    Picture { name: String, width: f32, height: f32 },
    Missing { words: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LineSpan {
    start: u32,
    end_and_hyphen: u32,
}

impl LineSpan {
    #[inline]
    fn new(start: usize, end: usize, hyphen: bool) -> LineSpan {
        LineSpan { start: start as u32, end_and_hyphen: (end as u32 & 0x7FFF_FFFF) | if hyphen { 0x8000_0000 } else { 0 } }
    }

    #[inline]
    fn start(self) -> usize {
        self.start as usize
    }

    #[inline]
    fn end(self) -> usize {
        (self.end_and_hyphen & 0x7FFF_FFFF) as usize
    }

    #[inline]
    fn hyphen(self) -> bool {
        self.end_and_hyphen & 0x8000_0000 != 0
    }
}

#[derive(Clone, Debug)]
pub struct Composed {
    pub display: String,
    pub spans: Vec<(Range<usize>, Face)>,
    pub hyphens: Vec<Range<usize>>,
    /// The spaces that only keep a last line from going up.
    gaps: Vec<usize>,
    anchors: Vec<(usize, usize)>,
    pub links: Vec<(Range<usize>, String)>,
}

impl Composed {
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

    /// The parts of `range` that show text of the book.
    pub fn parts(&self, range: Range<usize>) -> Vec<Range<usize>> {
        let mut start = range.start;
        let mut out = Vec::new();
        for &gap in self.gaps.iter().filter(|gap| range.contains(gap)) {
            out.push(start..gap);
            start = gap + 1;
        }
        out.push(start..range.end);
        out.retain(|part| !part.is_empty());
        out
    }
}

#[derive(Clone, Debug)]
pub struct Laid {
    pub shape: Shape,
    lines: Vec<LineSpan>,
    caps: u32,
    pub indent: f32,
    pub marker: String,
    pub marker_link: Option<String>,
    pub hang: f32,
    /// The space at the left of an item in a list inside another list.
    pub left: f32,
    pub height: f32,
    pub air: f32,
    pub align: Align,
    pub small: bool,
    /// Small text in Pages: the room from its top to the end of the page, and the height of a page.
    room: Option<(f32, f32)>,
    composed: OnceCell<Composed>,
}

impl Laid {
    fn bare(shape: Shape, height: f32) -> Laid {
        Laid {
            shape,
            lines: vec![LineSpan::new(0, 0, false)],
            caps: 0,
            indent: 0.0,
            marker: String::new(),
            marker_link: None,
            hang: 0.0,
            left: 0.0,
            height,
            air: 0.0,
            align: Align::Start,
            small: false,
            room: None,
            composed: OnceCell::new(),
        }
    }

    #[cfg(test)]
    #[inline]
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    #[inline]
    pub fn last_line_start(&self) -> usize {
        self.lines.last().map_or(0, |l| l.start())
    }

    pub fn line_of(&self, source: usize) -> usize {
        self.lines.partition_point(|l| l.start() <= source).saturating_sub(1)
    }

    pub fn line_top(&self, source: usize, line: f32) -> f32 {
        self.row_top(self.line_of(source), line)
    }

    /// A line of small text that does not fit at the end of a page starts the next page.
    fn row_top(&self, row: usize, line: f32) -> f32 {
        if !self.small {
            return row as f32 * line + if self.shape == Shape::Heading { line } else { 0.0 };
        }
        let step = small_line(line);
        let Some((room, page)) = self.room else { return row as f32 * step };
        let fit = |height: f32| ((height + 0.5) / step) as usize;
        match row.checked_sub(fit(room)) {
            Some(rest) => {
                let each = fit(page).max(1);
                room + (rest / each) as f32 * page + (rest % each) as f32 * step
            }
            None => row as f32 * step,
        }
    }

    /// If only some lines of small text are between `from` and `to`: their top, their height, and the height of the lines before them.
    pub fn part(&self, from: f32, to: f32, line: f32) -> Option<(f32, f32, f32)> {
        self.room?;
        let before = |y: f32| (0..self.lines.len()).take_while(|&row| self.row_top(row, line) < y - 0.5).count();
        let (first, end) = (before(from), before(to));
        let step = small_line(line);
        (end - first < self.lines.len()).then(|| (self.row_top(first, line), (end - first) as f32 * step, first as f32 * step))
    }

    pub fn composed(&self, block: &Block) -> &Composed {
        self.composed.get_or_init(|| {
            let heading = self.shape == Shape::Heading;
            let caps = self.caps as usize;
            let mut out = compose_spans(&block.text, &self.lines, caps);
            if heading {
                if block.marks.iter().any(|mark| mark.italic) {
                    let italics: Vec<Mark> = block.marks.iter().filter(|mark| mark.italic).map(|mark| Mark { bold: false, ..mark.clone() }).collect();
                    let block_faces = faces(&block.text, &italics, 0);
                    out.spans = block_faces
                        .iter()
                        .filter(|(_, face)| *face != Face::Regular)
                        .map(|(range, face)| (out.display_at(range.start)..out.display_at(range.end), *face))
                        .filter(|(range, _)| !range.is_empty())
                        .collect();
                }
            } else if !block.marks.is_empty() || caps > 0 {
                let block_faces = faces(&block.text, &block.marks, caps);
                out.spans = block_faces
                    .iter()
                    .filter(|(_, face)| *face != Face::Regular)
                    .map(|(range, face)| (out.display_at(range.start)..out.display_at(range.end), *face))
                    .filter(|(range, _)| !range.is_empty())
                    .collect();
            }
            if !block.links.is_empty() {
                out.links = block
                    .links
                    .iter()
                    .filter_map(|link| {
                        let target = link_target(link)?;
                        let range = out.display_at(link.range.start)..out.display_at(link.range.end);
                        (!range.is_empty()).then_some((range, target))
                    })
                    .collect();
            }
            out
        })
    }
}

#[derive(Clone)]
pub struct Column {
    pub blocks: Vec<Laid>,
    pub tops: Vec<f32>,
    /// The top of the last line or picture. The space after it holds nothing to turn to.
    pub last: f32,
}

impl Column {
    pub fn height(&self) -> f32 {
        self.tops.last().zip(self.blocks.last()).map_or(0.0, |(top, laid)| top + laid.height)
    }

    pub fn pages(&self, page: f32) -> usize {
        if page <= 0.0 || !page.is_finite() {
            return 1;
        }
        ((self.last + 0.5) / page) as usize + 1
    }

    /// The top of the line of a place, which must be in this chapter.
    pub fn line_at(&self, place: Place, line: f32) -> Option<f32> {
        Some(self.tops.get(place.block)? + self.blocks.get(place.block)?.line_top(place.offset, line))
    }

    pub fn page_of(&self, block: usize, offset: usize, line: f32, page: f32) -> usize {
        if page <= 0.0 || !page.is_finite() {
            return 0;
        }
        let Some(laid) = self.blocks.get(block) else { return 0 };
        (((self.tops[block] + laid.line_top(offset, line)).min(self.last) + 0.5) / page).max(0.0) as usize
    }

    pub fn at(&self, y: f32, line: f32) -> (usize, usize) {
        let block = self.tops.partition_point(|top| *top <= y + 0.5).saturating_sub(1);
        let Some(laid) = self.blocks.get(block) else { return (0, 0) };
        match (0..laid.lines.len()).find(|&row| laid.row_top(row, line) >= y - self.tops[block] - 0.5) {
            Some(row) => (block, laid.lines[row].start()),
            None if block + 1 < self.blocks.len() => (block + 1, 0),
            None => (block, laid.last_line_start()),
        }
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
    #[inline]
    fn of(style: TextStyle, family: &'static str, epoch: u64) -> FaceKey {
        FaceKey { epoch, family, size: style.size.to_bits(), weight: style.weight.to_bits(), italic: style.italic }
    }

    #[inline]
    fn style(self, line_height: f32) -> TextStyle {
        let base = TextStyle { line_height, ..TextStyle::new(f32::from_bits(self.size), f32::from_bits(self.weight)) }.family(Family::Named(self.family));
        if self.italic { base.italic() } else { base }
    }
}

const EXTRA_CHARS: [char; 7] = ['‘', '’', '“', '”', '–', '—', '…'];
const NO_PREV: usize = 0;
/// ASCII separator present in every Latin typeface that does not kern with letters or punctuation.
const SEP: char = '^';

#[inline]
fn slot_char(slot: u8) -> char {
    if slot >= 33 { slot as char } else { EXTRA_CHARS[(slot - 1) as usize] }
}

#[inline]
fn is_f_lig_pair(prev: u8, cur: u8) -> bool {
    prev == b'f' && matches!(cur, b'f' | b'i' | b'l' | b't' | b'b' | b'h' | b'j' | b'k')
}

#[inline]
fn decode_slot(bytes: &[u8], i: &mut usize) -> Option<Result<u8, ()>> {
    let b = bytes[*i];
    if (33..=126).contains(&b) {
        *i += 1;
        return Some(Ok(b));
    }
    let three = bytes.get(*i..*i + 3)?;
    if three == JOINER_UTF8 {
        *i += 3;
        return Some(Err(()));
    }
    let slot = EXTRA_UTF8.iter().position(|extra| extra == three)?;
    *i += 3;
    Some(Ok(slot as u8 + 1))
}

const EXTRA_UTF8: [[u8; 3]; 7] = {
    let mut out = [[0; 3]; 7];
    let mut k = 0;
    while k < 7 {
        out[k] = utf8(EXTRA_CHARS[k]);
        k += 1;
    }
    out
};
const JOINER_UTF8: [u8; 3] = utf8(JOINER);

const fn utf8(c: char) -> [u8; 3] {
    let mut buf = [0; 4];
    let bytes = c.encode_utf8(&mut buf).as_bytes();
    [bytes[0], bytes[1], bytes[2]]
}

struct FontMetrics {
    style: TextStyle,
    space: f32,
    hyphen: f32,
    min_hyphen_room: f32,
    adv: Box<[[f32; 128]; 128]>,
    warm_pairs: usize,
    words: FastMap<Box<str>, f32>,
}

impl FontMetrics {
    fn new(ts: &mut TextSystem, style: TextStyle) -> FontMetrics {
        let mut slots = [0u8; 101];
        for i in 0..7 {
            slots[i] = (i + 1) as u8;
        }
        for b in 33u8..=126 {
            slots[7 + (b - 33) as usize] = b;
        }

        let mut singles = String::with_capacity(101 * 4 + 32);
        let mut spots = [(0u8, 0usize, 0usize); 101];
        singles.push(SEP);
        for (idx, &slot) in slots.iter().enumerate() {
            let start = singles.len();
            singles.push(slot_char(slot));
            let end = singles.len();
            singles.push(SEP);
            spots[idx] = (slot, start, end);
        }
        let nn_space_start = singles.len();
        singles.push_str("n n");
        let nn_space_end = singles.len();
        singles.push(SEP);

        let rl = ts.run_layout(&Run::new(singles), style, 1.0);
        let mut adv: Box<[[f32; 128]; 128]> = vec![[f32::NAN; 128]; 128].into_boxed_slice().try_into().unwrap();
        for &(slot, start, end) in &spots {
            adv[NO_PREV][slot as usize] = rl.x(end).unwrap_or(0.0) - rl.x(start).unwrap_or(0.0);
        }
        let w_n_n = rl.x(nn_space_end).unwrap_or(0.0) - rl.x(nn_space_start).unwrap_or(0.0);
        let space = (w_n_n - 2.0 * adv[NO_PREV][b'n' as usize]).max(0.0);
        let hyphen = adv[NO_PREV][b'-' as usize];
        let min_alpha = (b'a'..=b'z').map(|b| adv[NO_PREV][b as usize]).fold(f32::INFINITY, f32::min);
        let min_hyphen_room = if min_alpha.is_finite() { hyphen + min_alpha * 1.5 } else { hyphen };
        FontMetrics { style, space, hyphen, min_hyphen_room, adv, warm_pairs: 0, words: FastMap::default() }
    }

    fn prewarm_pairs(&mut self, ts: &mut TextSystem, pairs: &[(u8, u8)]) {
        if pairs.is_empty() {
            return;
        }
        self.warm_pairs += pairs.len();
        let mut joined = String::with_capacity(320 * 6);
        let mut spots: Vec<(u8, u8, usize, usize)> = Vec::with_capacity(320);
        for chunk in pairs.chunks(320) {
            joined.clear();
            spots.clear();
            joined.push(SEP);
            for &(a, b) in chunk {
                let start = joined.len();
                joined.push(slot_char(a));
                joined.push(slot_char(b));
                let end = joined.len();
                joined.push(SEP);
                spots.push((a, b, start, end));
            }
            let rl = ts.run_layout(&Run::new(joined.clone()), self.style, 1.0);
            for &(a, b, start, end) in &spots {
                let w2 = rl.x(end).unwrap_or(0.0) - rl.x(start).unwrap_or(0.0);
                let ca = self.adv[NO_PREV][a as usize];
                let cb = self.adv[NO_PREV][b as usize];
                let k = w2 - (ca + cb);
                self.adv[a as usize][b as usize] = cb + if k.abs() < 0.025 { 0.0 } else { k };
            }
        }
    }

    fn prewarm_words(&mut self, ts: &mut TextSystem, words: &[&str]) {
        if words.is_empty() {
            return;
        }
        let mut todo: Vec<&str> = Vec::new();
        let mut seen: FastSet<&str> = FastSet::default();
        for &w in words {
            if w.is_empty() || self.words.contains_key(w) || !seen.insert(w) {
                continue;
            }
            if is_ltr_simple(w) {
                todo.push(w);
            } else {
                let width = ts.measure(w, self.style, 1.0).0;
                self.words.insert(w.into(), width);
            }
        }
        if todo.is_empty() {
            return;
        }
        let mut joined = String::with_capacity(128 * 14);
        let mut spots: Vec<(&str, usize, usize)> = Vec::with_capacity(128);
        for chunk in todo.chunks(128) {
            joined.clear();
            spots.clear();
            joined.push(SEP);
            for &w in chunk {
                let start = joined.len();
                joined.push_str(w);
                let end = joined.len();
                joined.push(SEP);
                spots.push((w, start, end));
            }
            let rl = ts.run_layout(&Run::new(joined.clone()), self.style, 1.0);
            for &(w, start, end) in &spots {
                if let Some((end, start)) = rl.x(end).zip(rl.x(start)) {
                    self.words.insert(w.into(), end - start);
                }
            }
        }
    }

    #[inline]
    fn step(&mut self, ts: &mut TextSystem, prev: u8, cur: u8) -> f32 {
        let a = self.adv[prev as usize][cur as usize];
        if !a.is_nan() {
            return a;
        }
        let mut s = String::with_capacity(10);
        s.push(SEP);
        let start = s.len();
        s.push(slot_char(prev));
        s.push(slot_char(cur));
        let end = s.len();
        s.push(SEP);
        let rl = ts.run_layout(&Run::new(s), self.style, 1.0);
        let ca = self.adv[NO_PREV][prev as usize];
        let cb = self.adv[NO_PREV][cur as usize];
        let w2 = rl.x(end).zip(rl.x(start)).map_or(ca + cb, |(e, s)| e - s);
        let k = w2 - (ca + cb);
        let val = cb + if k.abs() < 0.025 { 0.0 } else { k };
        self.adv[prev as usize][cur as usize] = val;
        self.warm_pairs += 1;
        val
    }

    #[inline]
    fn measure_table(&mut self, ts: &mut TextSystem, piece: &str) -> Option<f32> {
        let bytes = piece.as_bytes();
        let mut i = 0;
        let mut sum = 0.0f32;
        let mut prev = NO_PREV as u8;
        while i < bytes.len() {
            if let Ok(cur) = decode_slot(bytes, &mut i)? {
                if is_f_lig_pair(prev, cur) {
                    return None;
                }
                sum += self.step(ts, prev, cur);
                prev = cur;
            }
        }
        Some(sum)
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
        if let Some(width) = self.measure_table(ts, piece) {
            return width;
        }
        if let Some(&width) = self.words.get(piece) {
            return width;
        }
        let width = if is_ltr_simple(piece) {
            let mut buf = String::with_capacity(piece.len() + 4);
            buf.push(SEP);
            let start = buf.len();
            buf.push_str(piece);
            let end = buf.len();
            buf.push(SEP);
            let rl = ts.run_layout(&Run::new(buf), self.style, 1.0);
            rl.x(end).zip(rl.x(start)).map_or_else(|| ts.measure(piece, self.style, 1.0).0, |(e, s)| e - s)
        } else {
            ts.measure(piece, self.style, 1.0).0
        };
        self.words.insert(piece.into(), width);
        width
    }
}

fn is_ltr_simple(s: &str) -> bool {
    if s.is_ascii() {
        return true;
    }
    !s.chars().any(|c| {
        let u = c as u32;
        (0x0590..=0x08FF).contains(&u) || (0x200E..=0x206F).contains(&u) && u != 0x2060 || (0xFB1D..=0xFEFF).contains(&u) || (0x10800..=0x10FFF).contains(&u) || (0x1E800..=0x1EFFF).contains(&u)
    })
}

enum SmallBreaks {
    Inline { len: u8, cuts: [u8; 7] },
    Heap(Box<[usize]>),
}

impl SmallBreaks {
    fn from_vec(v: Vec<usize>) -> SmallBreaks {
        if v.len() <= 7 && v.iter().all(|&x| x <= u8::MAX as usize) {
            let mut cuts = [0u8; 7];
            for (slot, &val) in cuts.iter_mut().zip(&v) {
                *slot = val as u8;
            }
            SmallBreaks::Inline { len: v.len() as u8, cuts }
        } else {
            SmallBreaks::Heap(v.into_boxed_slice())
        }
    }

    #[inline]
    fn push_into(&self, out: &mut Vec<usize>) {
        match self {
            SmallBreaks::Inline { len, cuts } => {
                for &c in &cuts[..*len as usize] {
                    out.push(c as usize);
                }
            }
            SmallBreaks::Heap(slice) => out.extend_from_slice(slice),
        }
    }
}

struct SharedCache {
    ts: TextSystem,
    fonts: FastMap<FaceKey, FontMetrics>,
    hyphens: FastMap<Box<str>, SmallBreaks>,
    raw_cuts: Vec<usize>,
    cuts_buf: Vec<(usize, bool)>,
}

impl Default for SharedCache {
    fn default() -> SharedCache {
        SharedCache { ts: TextSystem::new(crate::theme::FONTS, crate::theme::FAMILIES), fonts: FastMap::default(), hyphens: FastMap::default(), raw_cuts: Vec::new(), cuts_buf: Vec::new() }
    }
}

thread_local! {
    static CACHE: RefCell<SharedCache> = RefCell::new(SharedCache::default());
}

/// Runs `f` with the fonts that books have added, then drops old shapes from the cache.
fn with_cache<R>(f: impl FnOnce(&mut SharedCache) -> R) -> R {
    CACHE.with_borrow_mut(|cache| {
        if cache.ts.follow_full_faces() {
            cache.fonts.clear();
        }
        let result = f(cache);
        cache.ts.end_commit();
        result
    })
}

#[derive(Clone, Copy)]
struct WordRun {
    start: u32,
    end_flags: u32,
    width: f32,
}

impl WordRun {
    const HARD_BIT: u32 = 1 << 30;
    const DASH_BIT: u32 = 1 << 31;
    const END_MASK: u32 = (1 << 30) - 1;

    #[inline]
    fn new(start: usize, end: usize, hard: bool, has_dash: bool, width: f32) -> WordRun {
        let mut ef = (end as u32) & Self::END_MASK;
        if hard {
            ef |= Self::HARD_BIT;
        }
        if has_dash {
            ef |= Self::DASH_BIT;
        }
        WordRun { start: start as u32, end_flags: ef, width }
    }

    #[inline]
    fn start(self) -> usize {
        self.start as usize
    }

    #[inline]
    fn end(self) -> usize {
        (self.end_flags & Self::END_MASK) as usize
    }

    #[inline]
    fn hard(self) -> bool {
        self.end_flags & Self::HARD_BIT != 0
    }

    #[inline]
    fn has_dash(self) -> bool {
        self.end_flags & Self::DASH_BIT != 0
    }
}

#[derive(Clone, Copy)]
enum MeasuredBlock {
    Other,
    Opening { one_line_width: f32, one_line_height: f32 },
    Single { start: u32, end: u32, key: FaceKey },
    Multi { start: u32, end: u32, key: FaceKey },
}

struct MeasuredChapter {
    words: Vec<WordRun>,
    blocks: Vec<MeasuredBlock>,
}

/// A chapter with more blocks than this is laid out in pieces.
const LONG: usize = 256;
const PIECE: usize = 64;

pub struct Flow {
    pub ty: Type,
    pub rev: u64,
    pub changed: Instant,
    hyphenate: bool,
    english: bool,
    indented: bool,
    columns: Vec<Option<Rc<Column>>>,
    /// The pieces of the long chapters that have no column yet, by chapter and number.
    pieces: FastMap<(usize, usize), Rc<Column>>,
    /// The old columns of the long chapters, until the new ones are complete. Only for the scroll layout.
    last: FastMap<usize, Rc<Column>>,
    /// The words of each part of a chapter that was laid out.
    measured: Vec<FastMap<Range<usize>, MeasuredChapter>>,
    measured_epoch: u64,
    next_pending: usize,
    chapter_bytes: Vec<usize>,
    page_prefix: Vec<usize>,
    cached_page_height: f32,
}

fn dictionary() -> Option<&'static Standard> {
    static DICTIONARY: OnceLock<Option<Standard>> = OnceLock::new();
    DICTIONARY.get_or_init(|| Standard::from_embedded(Language::EnglishUS).ok()).as_ref()
}

#[inline]
fn hyphenate_cached(hyphens: &mut FastMap<Box<str>, SmallBreaks>, word: &str, out: &mut Vec<usize>) {
    if let Some(cached) = hyphens.get(word) {
        cached.push_into(out);
        return;
    }
    let breaks = dictionary().map(|d| d.hyphenate(word).breaks).unwrap_or_default();
    out.extend_from_slice(&breaks);
    hyphens.insert(word.into(), SmallBreaks::from_vec(breaks));
}

#[allow(clippy::too_many_arguments)]
fn break_from_words(
    text: &str,
    words: &[WordRun],
    width: f32,
    indent: f32,
    skip: usize,
    do_hyphenate: bool,
    metrics: &mut FontMetrics,
    ts: &mut TextSystem,
    hyphens: &mut FastMap<Box<str>, SmallBreaks>,
    raw_cuts: &mut Vec<usize>,
    cuts_buf: &mut Vec<(usize, bool)>,
) -> Vec<LineSpan> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let skip = skip.min(len);
    let mut lines = Vec::with_capacity((len / 64).max(1));
    let space_w = metrics.space;
    let hyphen_w = metrics.hyphen;
    let min_hyphen_room = metrics.min_hyphen_room;
    let mut start = skip;
    let mut used = 0.0f32;
    let mut end = skip;

    for &w in words {
        let mut word_start = w.start();
        let stop = w.end();
        let mut word_width = w.width;
        let mut word_dash = w.has_dash();
        let limit = width - if lines.is_empty() { indent } else { 0.0 };
        let gap = if end > start {
            if word_start == end + 1 && bytes[end] == b' ' {
                space_w
            } else {
                metrics.measure(ts, &text[end..word_start])
            }
        } else {
            0.0
        };
        if used + gap + word_width <= limit {
            used += gap + word_width;
            end = stop;
        } else {
            loop {
                let limit = width - if lines.is_empty() { indent } else { 0.0 };
                let gap = if end > start {
                    if word_start == end + 1 && bytes[end] == b' ' {
                        space_w
                    } else {
                        metrics.measure(ts, &text[end..word_start])
                    }
                } else {
                    0.0
                };
                if used + gap + word_width <= limit {
                    used += gap + word_width;
                    end = stop;
                    break;
                }
                let room = limit - used - gap;
                let can_split = end == start || (do_hyphenate && room >= min_hyphen_room) || (word_dash && room > 0.0);
                let split = if can_split {
                    let word_str = &text[word_start..stop];
                    let mut split_fn = |word: &str, out: &mut Vec<usize>| {
                        if do_hyphenate {
                            hyphenate_cached(hyphens, word, out);
                        }
                    };
                    cuts_into(word_str, &mut split_fn, raw_cuts, cuts_buf);
                    if end == start && cuts_buf.is_empty() {
                        used += gap + word_width;
                        end = stop;
                        break;
                    }
                    pick_split_single(word_str, word_start, cuts_buf, room, hyphen_w, metrics, ts)
                } else {
                    None
                };
                match split {
                    Some((cut, hyphen)) => {
                        lines.push(LineSpan::new(start, cut, hyphen));
                        word_start = cut;
                        start = cut;
                        (used, end) = (0.0, start);
                        word_width = metrics.measure(ts, &text[word_start..stop]);
                        word_dash = has_break_dash(&text[word_start..stop]);
                    }
                    None if end == start => {
                        used += gap + word_width;
                        end = stop;
                        break;
                    }
                    None => {
                        lines.push(LineSpan::new(start, end, false));
                        start = word_start;
                        if word_width <= width {
                            used = word_width;
                            end = stop;
                            break;
                        }
                        (used, end) = (0.0, start);
                    }
                }
            }
        }
        if w.hard() {
            lines.push(LineSpan::new(start, end, false));
            start = (stop + 1).min(len);
            (used, end) = (0.0, start);
        }
    }
    if end > start || lines.is_empty() {
        lines.push(LineSpan::new(start, end.max(start), false));
    }
    lines
}

#[allow(clippy::too_many_arguments)]
fn break_single_face(
    text: &str,
    width: f32,
    indent: f32,
    skip: usize,
    do_hyphenate: bool,
    metrics: &mut FontMetrics,
    ts: &mut TextSystem,
    hyphens: &mut FastMap<Box<str>, SmallBreaks>,
    raw_cuts: &mut Vec<usize>,
    cuts_buf: &mut Vec<(usize, bool)>,
    words_out: &mut Vec<WordRun>,
) -> Vec<LineSpan> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let skip = skip.min(len);
    let mut lines = Vec::with_capacity((len / 64).max(1));
    let space_w = metrics.space;
    let hyphen_w = metrics.hyphen;
    let min_hyphen_room = metrics.min_hyphen_room;
    let mut start = skip;
    let mut used = 0.0f32;
    let mut end = skip;
    let mut at = skip;

    while at < len {
        let mut p = at;
        let mut whole = 0.0f32;
        let mut prev = NO_PREV;
        let mut maybe_dash = false;
        {
            let adv: &[[f32; 128]; 128] = &metrics.adv;
            while p < len {
                let b = bytes[p];
                if b > b' ' && b < 127 {
                    if matches!(b, b'-' | b'?') && p > at {
                        maybe_dash = true;
                    }
                    whole += adv[prev][b as usize];
                    prev = b as usize;
                    p += 1;
                    continue;
                }
                if b == b' ' || b == b'\n' {
                    break;
                }
                if b == 0xE2 && p + 2 < len {
                    let b1 = bytes[p + 1];
                    let b2 = bytes[p + 2];
                    if b1 == 0x80 {
                        let slot = match b2 {
                            0x98 => 1,
                            0x99 => 2,
                            0x9C => 3,
                            0x9D => 4,
                            0x93 => {
                                if p > at {
                                    maybe_dash = true;
                                }
                                5
                            }
                            0x94 => {
                                if p > at {
                                    maybe_dash = true;
                                }
                                6
                            }
                            0xA6 => {
                                if p > at {
                                    maybe_dash = true;
                                }
                                7
                            }
                            _ => {
                                if b2 == 0x90 && p > at {
                                    maybe_dash = true;
                                }
                                0
                            }
                        };
                        if slot != 0 {
                            whole += adv[prev][slot];
                            prev = slot;
                            p += 3;
                            continue;
                        }
                    } else if b1 == 0x81 && b2 == 0xA0 {
                        p += 3;
                        continue;
                    }
                }
                maybe_dash = true;
                whole = f32::NAN;
                p += 1;
                while p < len && bytes[p] != b' ' && bytes[p] != b'\n' {
                    p += 1;
                }
                break;
            }
        }
        let stop = p;
        let hard = stop < len && bytes[stop] == b'\n';
        if whole.is_nan() {
            whole = metrics.measure(ts, &text[at..stop]);
        }
        let has_dash = maybe_dash && has_break_dash(&text[at..stop]);
        words_out.push(WordRun::new(at, stop, hard, has_dash, whole));

        let mut word_start = at;
        let mut word_width = whole;
        let mut word_dash = has_dash;
        loop {
            let limit = width - if lines.is_empty() { indent } else { 0.0 };
            let gap = if end > start {
                if word_start == end + 1 && bytes[end] == b' ' {
                    space_w
                } else {
                    metrics.measure(ts, &text[end..word_start])
                }
            } else {
                0.0
            };
            if used + gap + word_width <= limit {
                used += gap + word_width;
                end = stop;
                break;
            }
            let room = limit - used - gap;
            let can_split = end == start || (do_hyphenate && room >= min_hyphen_room) || (word_dash && room > 0.0);
            let split = if can_split {
                let word_str = &text[word_start..stop];
                let mut split_fn = |w: &str, out: &mut Vec<usize>| {
                    if do_hyphenate {
                        hyphenate_cached(hyphens, w, out);
                    }
                };
                cuts_into(word_str, &mut split_fn, raw_cuts, cuts_buf);
                if end == start && cuts_buf.is_empty() {
                    used += gap + word_width;
                    end = stop;
                    break;
                }
                pick_split_single(word_str, word_start, cuts_buf, room, hyphen_w, metrics, ts)
            } else {
                None
            };
            match split {
                Some((cut, hyphen)) => {
                    lines.push(LineSpan::new(start, cut, hyphen));
                    word_start = cut;
                    start = cut;
                    (used, end) = (0.0, start);
                    word_width = metrics.measure(ts, &text[word_start..stop]);
                    word_dash = has_break_dash(&text[word_start..stop]);
                }
                None if end == start => {
                    used += gap + word_width;
                    end = stop;
                    break;
                }
                None => {
                    lines.push(LineSpan::new(start, end, false));
                    start = word_start;
                    if word_width <= width {
                        used = word_width;
                        end = stop;
                        break;
                    }
                    (used, end) = (0.0, start);
                }
            }
        }
        at = (stop + 1).min(len);
        if hard {
            lines.push(LineSpan::new(start, end, false));
            start = at;
            (used, end) = (0.0, start);
        }
    }
    if end > start || lines.is_empty() {
        lines.push(LineSpan::new(start, end.max(start), false));
    }
    lines
}

fn pick_split_single(
    word_str: &str,
    word_start: usize,
    cuts: &[(usize, bool)],
    room: f32,
    hyphen_w: f32,
    metrics: &mut FontMetrics,
    ts: &mut TextSystem,
) -> Option<(usize, bool)> {
    if cuts.is_empty() {
        return None;
    }
    let bytes = word_str.as_bytes();
    let mut i = 0usize;
    let mut sum = 0.0f32;
    let mut prev = NO_PREV as u8;
    let mut best: Option<(usize, bool)> = None;
    let mut fast_ok = true;
    for &(rel, hyphen) in cuts {
        while i < rel {
            let Some(decoded) = decode_slot(bytes, &mut i) else {
                fast_ok = false;
                break;
            };
            if let Ok(cur) = decoded {
                if is_f_lig_pair(prev, cur) {
                    fast_ok = false;
                    break;
                }
                sum += metrics.step(ts, prev, cur);
                prev = cur;
            }
        }
        if !fast_ok {
            break;
        }
        let extra = if hyphen { hyphen_w } else { 0.0 };
        if sum + extra <= room {
            best = Some((word_start + rel, hyphen));
        } else if sum > room {
            return best;
        }
    }
    if fast_ok {
        return best;
    }
    for &(rel, hyphen) in cuts.iter().rev() {
        let extra = if hyphen { hyphen_w } else { 0.0 };
        if metrics.measure(ts, &word_str[..rel]) + extra <= room {
            return Some((word_start + rel, hyphen));
        }
    }
    None
}

impl Flow {
    #[cfg(test)]
    pub fn new(ty: Type, book: &Book) -> Flow {
        let chapter_bytes = book.chapters.iter().map(|c| c.blocks.iter().map(|b| b.text.len()).sum()).collect();
        Flow::with_chapter_bytes(ty, book, chapter_bytes)
    }

    pub fn with_chapter_bytes(ty: Type, book: &Book, chapter_bytes: Vec<usize>) -> Flow {
        let english = book.meta.language.is_empty() || book.meta.language.to_lowercase().starts_with("en");
        let count = book.chapters.len();
        Flow {
            ty,
            rev: 1,
            changed: Instant::now(),
            hyphenate: ty.justify && english,
            english,
            indented: book.indented,
            columns: vec![None; count],
            pieces: FastMap::default(),
            last: FastMap::default(),
            measured: (0..count).map(|_| FastMap::default()).collect(),
            measured_epoch: rune::text::font_epoch(),
            next_pending: 0,
            chapter_bytes,
            page_prefix: Vec::new(),
            cached_page_height: 0.0,
        }
    }

    pub fn retype(&mut self, ty: Type, book: &Book) {
        if self.ty == ty {
            return;
        }
        let old = self.ty;
        self.ty = ty;
        self.rev += 1;
        self.changed = Instant::now();
        self.pieces.clear();
        if ty.page.is_some() {
            self.last.clear();
        }
        self.hyphenate = ty.justify && self.english;
        self.page_prefix.clear();

        let epoch = rune::text::font_epoch();
        let same_font = old.family == ty.family && old.size == ty.size && self.measured_epoch == epoch;
        if !same_font {
            for parts in &mut self.measured {
                parts.clear();
            }
            self.measured_epoch = epoch;
        }

        let same_breaks = same_font
            && old.column == ty.column
            && old.justify == ty.justify
            && old.tallest == ty.tallest;
        if same_breaks {
            let line_changed = old.line != ty.line || old.page.is_some() != ty.page.is_some();
            let grid = ty.line;
            let small_line = ty.small().line;
            let apart_space = self.space();
            for (ch, slot) in self.columns.iter_mut().enumerate() {
                let Some(col_rc) = slot else { continue };
                let has_opening_or_pic = col_rc.blocks.iter().any(|l| matches!(l.shape, Shape::Opening { .. } | Shape::Picture { .. } | Shape::Missing { .. }));
                let page_mode_changed = old.page.is_some() != ty.page.is_some();
                if line_changed && (has_opening_or_pic || (page_mode_changed && labels_next(book, ch))) {
                    if ty.page.is_none() && col_rc.blocks.len() > LONG {
                        self.last.insert(ch, col_rc.clone());
                    }
                    *slot = None;
                    if ch < self.next_pending {
                        self.next_pending = ch;
                    }
                    continue;
                }
                let mut blocks = col_rc.blocks.clone();
                if line_changed {
                    let chapter_blocks = book.chapters.get(ch).map(|c| c.blocks.as_slice()).unwrap_or(&[]);
                    for (i, laid) in blocks.iter_mut().enumerate() {
                        match laid.shape {
                            Shape::Gap => {
                                if laid.height > 0.0 {
                                    laid.height = grid;
                                }
                                laid.air = 0.0;
                            }
                            Shape::Heading => {
                                laid.height = laid.lines.len() as f32 * grid + grid;
                                laid.air = 0.0;
                            }
                            Shape::Text { .. } => {
                                if laid.small {
                                    let inked = laid.lines.len() as f32 * small_line;
                                    laid.height = (inked / grid).ceil() * grid + grid;
                                    laid.air = laid.height - inked;
                                } else {
                                    let is_para = chapter_blocks.get(i).is_some_and(|b| b.paragraph);
                                    let inked = laid.lines.len() as f32 * grid;
                                    let apart = if !self.indented && is_para { apart_space } else { 0.0 };
                                    laid.height = inked + apart;
                                    laid.air = apart;
                                }
                            }
                            Shape::Opening { .. } | Shape::Picture { .. } | Shape::Missing { .. } => {}
                        }
                    }
                    apply_spacing(chapter_blocks, &mut blocks, self.indented, apart_space);
                }
                *slot = Some(Rc::new(stack_blocks(blocks, ty)));
            }
            return;
        }

        for (chapter, slot) in self.columns.iter_mut().enumerate() {
            if let Some(column) = slot.take() && ty.page.is_none() && column.blocks.len() > LONG {
                self.last.insert(chapter, column);
            }
        }
        self.next_pending = 0;
    }

    pub fn laid(&self, chapter: usize) -> Option<Rc<Column>> {
        self.columns.get(chapter).cloned().flatten()
    }

    /// The column or the piece that holds a block, if there is one already, and the index of the block in it.
    pub fn laid_around(&self, chapter: usize, block: usize) -> Option<(Rc<Column>, usize)> {
        let piece = || Some((self.pieces.get(&(chapter, block / PIECE))?.clone(), block % PIECE));
        self.laid(chapter).map(|column| (column, block)).or_else(piece)
    }

    /// The last full column of a chapter. Page numbers come from it.
    pub fn last_column(&self, chapter: usize) -> Option<Rc<Column>> {
        self.laid(chapter).or_else(|| self.last.get(&chapter).cloned())
    }

    pub fn page_counts(&mut self, chapter: usize, column_width: f32, height: f32, font_size: f32) -> (usize, usize) {
        if self.page_prefix.is_empty() || self.cached_page_height != height {
            let per_page = (column_width * height / (font_size * font_size * 0.75)).max(200.0);
            self.page_prefix.clear();
            self.page_prefix.reserve(self.columns.len() + 1);
            let mut sum = 0usize;
            self.page_prefix.push(0);
            for (c, col) in self.columns.iter().enumerate() {
                let pages = match col.as_ref().or_else(|| self.last.get(&c)) {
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

    pub fn column(&mut self, book: &Book, chapter: usize, size: &mut dyn FnMut(&str) -> Option<(f32, f32)>) -> Rc<Column> {
        if let Some(column) = self.laid(chapter) {
            return column;
        }
        let source = book.chapters.get(chapter).map_or(&[][..], |c| &c.blocks);
        let mut blocks: Vec<Laid> = Vec::new();
        if self.pieces.keys().any(|piece| piece.0 == chapter) {
            for n in 0..source.len().div_ceil(PIECE) {
                let piece = self.piece(book, chapter, n, size);
                self.pieces.remove(&(chapter, n));
                blocks.extend(Rc::unwrap_or_clone(piece).blocks);
            }
        } else {
            blocks = self.lay(chapter, source, 0..source.len(), size);
        }
        if self.ty.page.is_none() && labels_next(book, chapter) {
            let label = &book.chapters[chapter].blocks[0];
            blocks[0] = with_cache(|cache| lay_opening_cached(&label.text, "", label, self.ty.title(), self.ty.column, self.ty.line, &mut cache.ts, None, None));
        }
        let column = Rc::new(stack_blocks(blocks, self.ty));
        if let Some(slot) = self.columns.get_mut(chapter) {
            *slot = Some(column.clone());
            self.last.remove(&chapter);
            self.page_prefix.clear();
        }
        column
    }

    /// The column that holds a block, and the index of the block in it. A long chapter with no full column gives one piece.
    pub fn around(&mut self, book: &Book, chapter: usize, block: usize, size: &mut dyn FnMut(&str) -> Option<(f32, f32)>) -> (Rc<Column>, usize) {
        let long = book.chapters.get(chapter).is_some_and(|c| c.blocks.len() > LONG);
        if long && self.laid(chapter).is_none() {
            // The first text can start with small capitals. The widths at a smaller text size depend on them, so they come first, as in a full layout.
            let first = book.chapters[chapter].blocks.iter().position(is_text).unwrap_or(0);
            self.piece(book, chapter, first / PIECE, size);
            (self.piece(book, chapter, block / PIECE, size), block % PIECE)
        } else {
            (self.column(book, chapter, size), block)
        }
    }

    /// The first piece that a long chapter still needs for its column.
    pub fn missing(&self, book: &Book, chapter: usize) -> Option<usize> {
        let blocks = book.chapters[chapter].blocks.len();
        if blocks <= LONG {
            return None;
        }
        (0..blocks.div_ceil(PIECE)).find(|n| !self.pieces.contains_key(&(chapter, *n)))
    }

    pub fn piece(&mut self, book: &Book, chapter: usize, n: usize, size: &mut dyn FnMut(&str) -> Option<(f32, f32)>) -> Rc<Column> {
        if let Some(piece) = self.pieces.get(&(chapter, n)) {
            return piece.clone();
        }
        let source = &book.chapters[chapter].blocks;
        let blocks = self.lay(chapter, source, n * PIECE..((n + 1) * PIECE).min(source.len()), size);
        let piece = Rc::new(stack_blocks(blocks, Type { page: None, ..self.ty }));
        self.pieces.insert((chapter, n), piece.clone());
        piece
    }

    pub fn pending(&mut self) -> Option<usize> {
        while self.next_pending < self.columns.len() && self.columns[self.next_pending].is_some() {
            self.next_pending += 1;
        }
        // The chapter on the screen comes first. This order also decides which word widths are measured together.
        let started = self.pieces.keys().map(|(chapter, _)| *chapter).min();
        started.or((self.next_pending < self.columns.len()).then_some(self.next_pending))
    }

    fn prewarm_blocks(&self, blocks: &[Block], cache: &mut SharedCache, epoch: u64) {
        const WARM_THRESHOLD: usize = 550;
        let body_key = FaceKey::of(self.ty.body(), self.ty.family, epoch);
        if cache.fonts.get(&body_key).is_some_and(|m| m.warm_pairs >= WARM_THRESHOLD) {
            return;
        }
        fn collect<'a>(
            ts: &mut TextSystem,
            fonts: &mut FastMap<FaceKey, FontMetrics>,
            by_key: &mut FastMap<FaceKey, (Vec<(u8, u8)>, Vec<&'a str>)>,
            family: &'static str,
            epoch: u64,
            style: TextStyle,
            slice: &'a str,
        ) {
            let key = FaceKey::of(style, family, epoch);
            let metrics = fonts.entry(key).or_insert_with(|| FontMetrics::new(ts, style));
            let (pairs, special) = by_key.entry(key).or_default();
            // A pair gets a width at once, so that a long chapter lists it only one time.
            let mut list = |a: u8, b: u8| {
                let width = &mut metrics.adv[a as usize][b as usize];
                if width.is_nan() {
                    *width = 0.0;
                    pairs.push((a, b));
                }
            };
            let bytes = slice.as_bytes();
            let len = bytes.len();
            let mut at = 0usize;
            while at < len {
                let mut p = at;
                let mut prev = NO_PREV as u8;
                let mut table_ok = true;
                while p < len {
                    let b = bytes[p];
                    if b == b' ' || b == b'\n' {
                        break;
                    }
                    if b > b' ' && b < 127 {
                        if prev != NO_PREV as u8 {
                            if is_f_lig_pair(prev, b) {
                                table_ok = false;
                            } else {
                                list(prev, b);
                            }
                        }
                        prev = b;
                        p += 1;
                        continue;
                    }
                    if let Some(decoded) = decode_slot(bytes, &mut p) {
                        if let Ok(cur) = decoded {
                            if prev != NO_PREV as u8 {
                                list(prev, cur);
                            }
                            prev = cur;
                        }
                        continue;
                    }
                    table_ok = false;
                    p += 1;
                    while p < len && bytes[p] != b' ' && bytes[p] != b'\n' {
                        p += 1;
                    }
                    break;
                }
                if !table_ok && p > at {
                    let word = &slice[at..p];
                    if !metrics.words.contains_key(word) {
                        special.push(word);
                    }
                }
                at = (p + 1).min(len);
            }
        }

        let SharedCache { ts, fonts, .. } = cache;
        let small_ty = self.ty.small();
        let mut by_key: FastMap<FaceKey, (Vec<(u8, u8)>, Vec<&str>)> = FastMap::default();
        for (i, block) in blocks.iter().enumerate() {
            match block.kind {
                Kind::Heading(level) if i > 0 || level == 6 => {
                    if block.marks.iter().any(|m| m.italic) {
                        let italics: Vec<Mark> = block.marks.iter().filter(|m| m.italic).map(|m| Mark { bold: false, ..m.clone() }).collect();
                        for (range, face) in faces(&block.text, &italics, 0) {
                            let style = if face == Face::Italic { self.ty.heading().italic() } else { self.ty.heading() };
                            collect(ts, fonts, &mut by_key, self.ty.family, epoch, style, &block.text[range]);
                        }
                    } else {
                        collect(ts, fonts, &mut by_key, self.ty.family, epoch, self.ty.heading(), &block.text);
                    }
                }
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
    }

    /// Lays out a part of the blocks of a chapter. Each block comes out as it does when the part is the full chapter.
    fn lay(&mut self, chapter: usize, blocks: &[Block], part: Range<usize>, size: &mut dyn FnMut(&str) -> Option<(f32, f32)>) -> Vec<Laid> {
        // The look of a block depends on the blocks before it, back to the last text, and on the next block.
        let from = blocks[..part.start].iter().rposition(is_text).unwrap_or(0);
        let to = (part.end + 1).min(blocks.len());
        let mut out: Vec<Laid> = Vec::with_capacity(to - from);
        if blocks.len() > LONG {
            // The first use of the cache changes the font epoch, and the next layout then measures the full chapter again.
            CACHE.with(|_| ());
        }
        let epoch = rune::text::font_epoch();
        let ty = self.ty;
        let small_ty = ty.small();
        let body_style = ty.body();
        let body_key = FaceKey::of(body_style, ty.family, epoch);
        let title_style = ty.title();
        let indented = self.indented;
        let hyphenate = self.hyphenate;
        let extra = self.space();
        if self.measured_epoch != epoch {
            for parts in &mut self.measured {
                parts.clear();
            }
            self.measured_epoch = epoch;
        }
        let existing_measured = self.measured.get_mut(chapter).and_then(|parts| parts.remove(&part));
        let building = existing_measured.is_none();
        let mut new_words: Vec<WordRun> = if building { Vec::with_capacity((to - from) * 16) } else { Vec::new() };
        let mut new_blocks: Vec<MeasuredBlock> = if building { Vec::with_capacity(to - from) } else { Vec::new() };

        let joined = match blocks {
            [label, title, ..] => matches!(label.kind, Kind::Heading(1..=5)) && matches!(title.kind, Kind::Heading(_)) && !label.text.contains('\n') && (numbers_a_part(&label.text) || !numbers_a_part(&title.text)),
            _ => false,
        };
        let mut text_blocks = blocks.iter().filter(|block| is_text(block)).peekable();
        let middle = text_blocks.peek().is_some() && text_blocks.all(|block| block.align == Align::Center);

        with_cache(|cache| {
            // The widths of the words depend a little on the words measured with them, so the first part measures those of the full chapter.
            if building && self.measured.get(chapter).is_none_or(|parts| parts.is_empty()) {
                self.prewarm_blocks(blocks, cache, epoch);
            }
            let SharedCache { ts, fonts, hyphens, raw_cuts, cuts_buf } = cache;
            fonts.entry(body_key).or_insert_with(|| FontMetrics::new(ts, body_style));
            let hangs = compute_hangs(blocks, ty, small_ty, epoch, ts, fonts);

            for i in from..to {
                let block = &blocks[i];
                let after_text = out.last().is_some_and(|l| matches!(l.shape, Shape::Text { .. }));
                let opens = out.iter().rposition(|l| l.height > 0.0).is_some_and(|last| matches!(out[last].shape, Shape::Opening { .. }));
                let cached_block = existing_measured.as_ref().and_then(|m| m.blocks.get(i - from).copied());
                let mut laid = match block.kind {
                    Kind::Heading(_) if i == 0 && joined => {
                        lay_opening_cached(&block.text, &blocks[1].text, &blocks[1], title_style, ty.column, ty.line, ts, cached_block, building.then_some(&mut new_blocks))
                    }
                    Kind::Heading(_) if i == 1 && joined => {
                        if building {
                            new_blocks.push(MeasuredBlock::Other);
                        }
                        Laid::bare(Shape::Gap, 0.0)
                    }
                    Kind::Heading(1..=5) if i == 0 => {
                        let (label, title) = label_of(&block.text);
                        lay_opening_cached(label, title, block, title_style, ty.column, ty.line, ts, cached_block, building.then_some(&mut new_blocks))
                    }
                    Kind::Heading(_) => {
                        lay_text_block(
                            block,
                            Shape::Heading,
                            0.0,
                            0,
                            hangs[i],
                            ty,
                            small_ty,
                            epoch,
                            indented,
                            false,
                            extra,
                            existing_measured.as_ref(),
                            cached_block,
                            building,
                            &mut new_words,
                            &mut new_blocks,
                            fonts,
                            ts,
                            hyphens,
                            raw_cuts,
                            cuts_buf,
                        )
                    }
                    Kind::Break if i > 0 && matches!(blocks[i - 1].kind, Kind::Heading(_)) => {
                        if building {
                            new_blocks.push(MeasuredBlock::Other);
                        }
                        Laid::bare(Shape::Gap, 0.0)
                    }
                    Kind::Break => {
                        if building {
                            new_blocks.push(MeasuredBlock::Other);
                        }
                        Laid::bare(Shape::Gap, ty.line)
                    }
                    Kind::Image => {
                        if building {
                            new_blocks.push(MeasuredBlock::Other);
                        }
                        let caption = blocks.get(i + 1).is_some_and(|next| next.small && next.align == Align::Center);
                        match block.image.as_deref().and_then(|name| Some((name, size(name)?))) {
                            Some((name, found)) => self.picture(name, found, block.wide, caption),
                            None => self.missing_picture(&block.text, caption, ts),
                        }
                    }
                    Kind::Quote => {
                        lay_text_block(
                            block,
                            Shape::Text { quote: true },
                            0.0,
                            0,
                            hangs[i],
                            ty,
                            small_ty,
                            epoch,
                            indented,
                            hyphenate,
                            extra,
                            existing_measured.as_ref(),
                            cached_block,
                            building,
                            &mut new_words,
                            &mut new_blocks,
                            fonts,
                            ts,
                            hyphens,
                            raw_cuts,
                            cuts_buf,
                        )
                    }
                    Kind::Para => {
                        let entry = i > 0 && matches!(blocks[i - 1].kind, Kind::Heading(_)) && linked(&blocks[i - 1]) && linked(block);
                        let indent = if indented && (after_text || entry) && block.align == Align::Start && !block.spaced && !block.unindented { ty.indent() } else { 0.0 };
                        let novel = indented && block.marks.is_empty() && block.marker == 0 && block.text.starts_with(|c: char| c.is_alphabetic() || matches!(c, '“' | '‘' | '"'));
                        let caps = if opens && novel { Some(opening_words(&block.text)).filter(|c| *c < block.text.len()).unwrap_or(0) } else { 0 };
                        lay_text_block(
                            block,
                            Shape::Text { quote: false },
                            indent,
                            caps,
                            hangs[i],
                            ty,
                            small_ty,
                            epoch,
                            indented,
                            hyphenate,
                            extra,
                            existing_measured.as_ref(),
                            cached_block,
                            building,
                            &mut new_words,
                            &mut new_blocks,
                            fonts,
                            ts,
                            hyphens,
                            raw_cuts,
                            cuts_buf,
                        )
                    }
                };
                if middle && matches!(block.kind, Kind::Heading(_)) {
                    laid.align = block.align;
                }
                out.push(laid);
            }
        });
        if let Some(parts) = self.measured.get_mut(chapter) {
            parts.insert(part.clone(), existing_measured.unwrap_or(MeasuredChapter { words: new_words, blocks: new_blocks }));
        }
        apply_spacing(&blocks[from..to], &mut out, indented, extra);
        out.truncate(part.end - from);
        out.drain(..part.start - from);
        out
    }

    fn space(&self) -> f32 {
        if self.ty.page.is_some() { self.ty.line } else { (self.ty.line * 0.6).round() }
    }

    fn picture(&self, name: &str, (width, height): (f32, f32), wide: bool, caption: bool) -> Laid {
        let ty = self.ty;
        let air = if caption { ty.line } else { 2.0 * ty.line };
        let spans = wide || width >= ty.column * 0.5;
        let widest = if spans { ty.column / width } else { (ty.column / width).min(1.0) };
        let scale = widest.min((ty.tallest - air).max(1.0) / height).clamp(0.0, 2.0);
        let (width, height) = ((width * scale).round().max(1.0), (height * scale).round().max(1.0));
        Laid::bare(Shape::Picture { name: name.to_string(), width, height }, (height / ty.line).ceil() * ty.line + air)
    }

    fn missing_picture(&self, alt: &str, caption: bool, ts: &mut TextSystem) -> Laid {
        let ty = self.ty;
        let alt = alt.split_whitespace().collect::<Vec<_>>().join(" ");
        let words = match alt.char_indices().nth(200) {
            _ if alt.is_empty() => "Ribbon cannot show this picture.".to_string(),
            Some((end, _)) => format!("Ribbon cannot show this picture: {}…", &alt[..end]),
            None => format!("Ribbon cannot show this picture: {alt}"),
        };
        let height = ts.layout_rich(&words, &[], ty.caption(), 1.0, Some(ty.column)).height();
        let air = if caption { ty.line } else { 2.0 * ty.line };
        Laid::bare(Shape::Missing { words }, (height / ty.line).ceil() * ty.line + air)
    }
}

pub fn link_target(link: &crate::book::html::Link) -> Option<String> {
    if let Some((chapter, block)) = link.to {
        return Some(format!("to:{chapter}:{block}"));
    }
    let href = link.href.trim();
    let web = ["http://", "https://", "mailto:"].iter().any(|scheme| href.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme)));
    web.then(|| format!("web:{href}"))
}

fn compute_hangs(blocks: &[Block], ty: Type, small_ty: Type, epoch: u64, ts: &mut TextSystem, fonts: &mut FastMap<FaceKey, FontMetrics>) -> Vec<f32> {
    let item = |block: &Block| (block.marker > 0 || block.continues) && matches!(block.kind, Kind::Para | Kind::Quote);
    let mut hangs: Vec<f32> = blocks
        .iter()
        .map(|block| {
            let bty = if block.small { small_ty } else { ty };
            if !item(block) {
                return (block.hang * bty.size).min(bty.column / 3.0);
            }
            let metrics = fonts.entry(FaceKey::of(bty.body(), bty.family, epoch)).or_insert_with(|| FontMetrics::new(ts, bty.body()));
            metrics.measure(ts, block.text[..block.marker].trim_end()) + bty.marker_gap()
        })
        .collect();
    let (mut at, mut hung) = (0, Vec::new());
    for list in blocks.chunk_by(|a, b| item(a) == item(b)) {
        let slice = &mut hangs[at..at + list.len()];
        if item(&list[0]) {
            let mut widest = vec![0.0f32; list.iter().map(|block| block.level + 1).max().unwrap_or(0)];
            for (block, hang) in list.iter().zip(slice.iter()).filter(|(block, _)| block.marker > 0) {
                widest[block.level] = widest[block.level].max(*hang);
            }
            // After a picture in an item, the text goes on where it stood before.
            hung.resize(hung.len().max(widest.len()), 0.0);
            for (hung, widest) in hung.iter_mut().zip(widest).filter(|(_, widest)| *widest > 0.0) {
                *hung = widest;
            }
            for (block, hang) in list.iter().zip(slice) {
                *hang = hung[block.level];
            }
        }
        at += list.len();
    }
    hangs
}

fn apply_spacing(blocks: &[Block], out: &mut [Laid], indented: bool, space: f32) {
    let quoted = |i: usize| blocks[i].kind == Kind::Quote || (i > 0 && blocks[i].align == Align::End && blocks[i - 1].kind == Kind::Quote);
    let apart = |i: usize, laid: &[Laid]| quoted(i) || laid[i].hang > 0.0;
    let is_text = |laid: &Laid| matches!(laid.shape, Shape::Text { .. });
    for i in 0..blocks.len().saturating_sub(1) {
        let ends = if indented { apart(i, out) != apart(i + 1, out) } else { out[i].hang > 0.0 && out[i + 1].hang == 0.0 && !blocks[i].paragraph };
        if ends && is_text(&out[i]) && is_text(&out[i + 1]) && !out[i].small {
            out[i].height += space;
            out[i].air += space;
        }
    }
    for i in 1..blocks.len() {
        let before = matches!(out[i - 1].shape, Shape::Text { .. } | Shape::Heading);
        let short = space - out[i - 1].air;
        if blocks[i].spaced && before && is_text(&out[i]) && short > 0.0 {
            out[i - 1].height += short;
            out[i - 1].air += short;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn lay_text_block(
    block: &Block,
    shape: Shape,
    indent: f32,
    caps: usize,
    hang: f32,
    ty: Type,
    small_ty: Type,
    epoch: u64,
    indented: bool,
    do_hyphenate: bool,
    extra: f32,
    existing_measured: Option<&MeasuredChapter>,
    cached_block: Option<MeasuredBlock>,
    building: bool,
    new_words: &mut Vec<WordRun>,
    new_blocks: &mut Vec<MeasuredBlock>,
    fonts: &mut FastMap<FaceKey, FontMetrics>,
    ts: &mut TextSystem,
    hyphens: &mut FastMap<Box<str>, SmallBreaks>,
    raw_cuts: &mut Vec<usize>,
    cuts_buf: &mut Vec<(usize, bool)>,
) -> Laid {
    let heading = shape == Shape::Heading;
    let small = block.small && !heading;
    let bty = if small { small_ty } else { ty };
    let quote = shape == Shape::Text { quote: true };
    let left = if heading { 0.0 } else { (block.level as f32 * ty.indent()).min(ty.column / 4.0) };
    let width = ty.column - left - hang - if quote { 2.0 * ty.indent() } else { 0.0 };
    let skip = if hang > 0.0 && !heading { block.marker } else { 0 };
    let indent = if hang > 0.0 { if skip > 0 || block.continues { 0.0 } else { -hang } } else { indent };
    let base_style = if heading { ty.heading() } else { bty.body() };
    let base_key = FaceKey::of(base_style, bty.family, epoch);
    let has_marks = if heading { block.marks.iter().any(|m| m.italic) } else { !block.marks.is_empty() };

    let lines = match (existing_measured, cached_block) {
        (Some(m), Some(MeasuredBlock::Single { start, end, key })) => {
            let metrics = fonts.entry(key).or_insert_with(|| FontMetrics::new(ts, key.style(bty.line)));
            break_from_words(&block.text, &m.words[start as usize..end as usize], width - 1.0, indent, skip, do_hyphenate, metrics, ts, hyphens, raw_cuts, cuts_buf)
        }
        (Some(m), Some(MeasuredBlock::Multi { start, end, key })) => {
            break_multi_from_words(block, heading, caps, &m.words[start as usize..end as usize], width - 1.0, indent, skip, do_hyphenate, bty, epoch, key, fonts, ts, hyphens, raw_cuts, cuts_buf)
        }
        _ if !has_marks && caps == 0 => {
            let metrics = fonts.entry(base_key).or_insert_with(|| FontMetrics::new(ts, base_style));
            let ws = new_words.len() as u32;
            let lines = break_single_face(&block.text, width - 1.0, indent, skip, do_hyphenate, metrics, ts, hyphens, raw_cuts, cuts_buf, new_words);
            if building {
                new_blocks.push(MeasuredBlock::Single { start: ws, end: new_words.len() as u32, key: base_key });
            }
            lines
        }
        _ => {
            let italics: Vec<Mark> = if heading {
                block.marks.iter().filter(|mark| mark.italic).map(|mark| Mark { bold: false, ..mark.clone() }).collect()
            } else {
                Vec::new()
            };
            let block_faces = faces(&block.text, if heading { &italics } else { &block.marks }, caps);
            let face_style = |face: Face| match (heading, face) {
                (true, Face::Italic) => ty.heading().italic(),
                (true, _) => ty.heading(),
                (false, face) => bty.face(face),
            };
            if block_faces.len() == 1 && block_faces[0].1 != Face::Caps {
                let style = face_style(block_faces[0].1);
                let key = FaceKey::of(style, bty.family, epoch);
                let metrics = fonts.entry(key).or_insert_with(|| FontMetrics::new(ts, style));
                let ws = new_words.len() as u32;
                let lines = break_single_face(&block.text, width - 1.0, indent, skip, do_hyphenate, metrics, ts, hyphens, raw_cuts, cuts_buf, new_words);
                if building {
                    new_blocks.push(MeasuredBlock::Single { start: ws, end: new_words.len() as u32, key });
                }
                lines
            } else {
                let uniform_spaces = all_spaces_regular(&block.text, skip, &block_faces);
                let ws = new_words.len() as u32;
                if uniform_spaces && building {
                    measure_multi_words(&block.text, skip, heading, &block_faces, bty, epoch, fonts, ts, new_words);
                    new_blocks.push(MeasuredBlock::Multi { start: ws, end: new_words.len() as u32, key: base_key });
                    break_multi_from_words(block, heading, caps, &new_words[ws as usize..], width - 1.0, indent, skip, do_hyphenate, bty, epoch, base_key, fonts, ts, hyphens, raw_cuts, cuts_buf)
                } else {
                    if building {
                        new_blocks.push(MeasuredBlock::Other);
                    }
                    let mut split = |word: &str, out: &mut Vec<usize>| {
                        if do_hyphenate {
                            hyphenate_cached(hyphens, word, out);
                        }
                    };
                    let mut measure = |piece: &str, face: Face| -> f32 {
                        let style = face_style(face);
                        let key = FaceKey::of(style, bty.family, epoch);
                        let metrics = fonts.entry(key).or_insert_with(|| FontMetrics::new(ts, style));
                        if face == Face::Caps {
                            let upper = piece.to_uppercase();
                            metrics.measure(ts, &upper)
                        } else {
                            metrics.measure(ts, piece)
                        }
                    };
                    let mut breaker = Breaker { width: width - 1.0, indent, skip, measure: &mut measure, hyphenate: &mut split };
                    breaker.lines(&block.text, &block_faces).into_iter().map(|l| LineSpan::new(l.range.start, l.range.end, l.hyphen)).collect()
                }
            }
        }
    };
    let apart = if !indented && block.paragraph && !heading { extra } else { 0.0 };
    let inked = lines.len() as f32 * bty.line;
    let height = if small { (inked / ty.line).ceil() * ty.line + ty.line } else { inked + if heading { ty.line } else { apart } };
    let air = if heading { 0.0 } else { height - inked };
    let marker = if skip > 0 { block.text[..skip].trim_end().to_string() } else { String::new() };
    let marker_link = if skip > 0 && !block.links.is_empty() {
        block.links.iter().find(|link| link.range.start < skip).and_then(link_target)
    } else {
        None
    };
    Laid {
        shape,
        lines,
        caps: caps as u32,
        indent,
        marker,
        marker_link,
        hang,
        left,
        height,
        air,
        align: if heading { Align::Start } else { block.align },
        small,
        room: None,
        composed: OnceCell::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn lay_opening_cached(
    label: &str,
    title: &str,
    from: &Block,
    style: TextStyle,
    column: f32,
    line: f32,
    ts: &mut TextSystem,
    cached: Option<MeasuredBlock>,
    out_blocks: Option<&mut Vec<MeasuredBlock>>,
) -> Laid {
    let hang = (from.hang * style.size).min(column / 3.0);
    let label_height = if label.is_empty() { 0.0 } else { ts.layout_rich(label, &[], label_style(), 1.0, Some(column)).height() + LABEL_GAP };
    let start = from.text.len().saturating_sub(title.len());
    let within = |range: &Range<usize>| (range.end > start).then(|| range.start.max(start) - start..range.end - start);
    let italic: Vec<Range<usize>> = from.marks.iter().filter(|mark| mark.italic).filter_map(|mark| within(&mark.range)).collect();
    let struck = from.struck.iter().filter_map(within).collect();
    let height = if title.is_empty() {
        if let Some(blocks) = out_blocks {
            blocks.push(MeasuredBlock::Other);
        }
        label_height
    } else {
        let avail = column - hang;
        let title_height = match cached {
            Some(MeasuredBlock::Opening { one_line_width, one_line_height }) if one_line_width <= avail - 1.0 => one_line_height,
            _ => {
                let spans: Vec<Span> = italic.iter().map(|range| Span::new(range.start, range.end).italic()).collect();
                let drawn = TextInput { content: title, spans: &spans, text_indent: -hang, style, blocks: &[], pills: &[], span_boxes: &[], inline_boxes: &[], no_wrap_ranges: &[], shape_key: None, wrap_anywhere: false, pretty: false, redacted: false, by_line: false, by_paragraph: false, dir: TextDir::Auto };
                let layout = ts.layout_for_spec(&drawn, 1.0, Some(avail), Default::default());
                let h = layout.height();
                if let Some(blocks) = out_blocks {
                    if !title.contains('\n') && h <= style.line_height + 0.5 {
                        blocks.push(MeasuredBlock::Opening { one_line_width: layout.width(), one_line_height: h });
                    } else {
                        blocks.push(MeasuredBlock::Other);
                    }
                }
                h
            }
        };
        ((label_height + title_height + TITLE_FOOT) / line).ceil() * line
    };
    Laid::bare(Shape::Opening { label: label.to_string(), title: title.to_string(), italic, struck, hang }, height)
}

fn all_spaces_regular(text: &str, skip: usize, block_faces: &[(Range<usize>, Face)]) -> bool {
    let bytes = text.as_bytes();
    for (range, face) in block_faces {
        if *face != Face::Regular {
            let start = range.start.max(skip);
            if start < range.end && bytes[start..range.end].contains(&b' ') {
                return false;
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn measure_span(text: &str, range: Range<usize>, heading: bool, block_faces: &[(Range<usize>, Face)], cursor: &mut usize, ty: Type, epoch: u64, fonts: &mut FastMap<FaceKey, FontMetrics>, ts: &mut TextSystem) -> f32 {
    while *cursor < block_faces.len() && block_faces[*cursor].0.end <= range.start {
        *cursor += 1;
    }
    let mut total = 0.0f32;
    let mut i = *cursor;
    while i < block_faces.len() && block_faces[i].0.start < range.end {
        let (r, face) = &block_faces[i];
        let part = &text[r.start.max(range.start)..r.end.min(range.end)];
        let style = match (heading, *face) {
            (true, Face::Italic) => ty.heading().italic(),
            (true, _) => ty.heading(),
            (false, f) => ty.face(f),
        };
        let key = FaceKey::of(style, ty.family, epoch);
        let metrics = fonts.entry(key).or_insert_with(|| FontMetrics::new(ts, style));
        total += if *face == Face::Caps {
            let upper = part.to_uppercase();
            metrics.measure(ts, &upper)
        } else {
            metrics.measure(ts, part)
        };
        i += 1;
    }
    total
}

#[allow(clippy::too_many_arguments)]
fn measure_multi_words(text: &str, skip: usize, heading: bool, block_faces: &[(Range<usize>, Face)], ty: Type, epoch: u64, fonts: &mut FastMap<FaceKey, FontMetrics>, ts: &mut TextSystem, out: &mut Vec<WordRun>) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut at = skip.min(len);
    let mut cursor = 0usize;
    while at < len {
        let mut stop = at;
        while stop < len && bytes[stop] != b' ' && bytes[stop] != b'\n' {
            stop += 1;
        }
        let hard = stop < len && bytes[stop] == b'\n';
        let w = measure_span(text, at..stop, heading, block_faces, &mut cursor, ty, epoch, fonts, ts);
        let dash = has_break_dash(&text[at..stop]);
        out.push(WordRun::new(at, stop, hard, dash, w));
        at = (stop + 1).min(len);
    }
}

#[allow(clippy::too_many_arguments)]
fn break_multi_from_words(
    block: &Block,
    heading: bool,
    caps: usize,
    words: &[WordRun],
    width: f32,
    indent: f32,
    skip: usize,
    do_hyphenate: bool,
    ty: Type,
    epoch: u64,
    body_key: FaceKey,
    fonts: &mut FastMap<FaceKey, FontMetrics>,
    ts: &mut TextSystem,
    hyphens: &mut FastMap<Box<str>, SmallBreaks>,
    raw_cuts: &mut Vec<usize>,
    cuts_buf: &mut Vec<(usize, bool)>,
) -> Vec<LineSpan> {
    let text = &block.text;
    let bytes = text.as_bytes();
    let len = bytes.len();
    let skip = skip.min(len);
    let mut lines = Vec::with_capacity((len / 64).max(1));
    let (space_w, hyphen_w, min_hyphen_room) = {
        let m = fonts.entry(body_key).or_insert_with(|| FontMetrics::new(ts, body_key.style(ty.line)));
        (m.space, m.hyphen, m.min_hyphen_room)
    };
    let mut block_faces: Option<Vec<(Range<usize>, Face)>> = None;
    let make_faces = || {
        if heading {
            let italics: Vec<Mark> = block.marks.iter().filter(|m| m.italic).map(|m| Mark { bold: false, ..m.clone() }).collect();
            faces(text, &italics, 0)
        } else {
            faces(text, &block.marks, caps)
        }
    };
    let mut start = skip;
    let mut used = 0.0f32;
    let mut end = skip;

    for &w in words {
        let mut word_start = w.start();
        let stop = w.end();
        let mut word_width = w.width;
        let mut word_dash = w.has_dash();
        let limit = width - if lines.is_empty() { indent } else { 0.0 };
        let gap = if end > start { space_w } else { 0.0 };
        if used + gap + word_width <= limit {
            used += gap + word_width;
            end = stop;
        } else {
            loop {
                let limit = width - if lines.is_empty() { indent } else { 0.0 };
                let gap = if end > start { space_w } else { 0.0 };
                if used + gap + word_width <= limit {
                    used += gap + word_width;
                    end = stop;
                    break;
                }
                let room = limit - used - gap;
                let can_split = end == start || (do_hyphenate && room >= min_hyphen_room) || (word_dash && room > 0.0);
                let split = if can_split {
                    let word_str = &text[word_start..stop];
                    let mut split_fn = |word: &str, out: &mut Vec<usize>| {
                        if do_hyphenate {
                            hyphenate_cached(hyphens, word, out);
                        }
                    };
                    cuts_into(word_str, &mut split_fn, raw_cuts, cuts_buf);
                    if end == start && cuts_buf.is_empty() {
                        used += gap + word_width;
                        end = stop;
                        break;
                    }
                    let bf = block_faces.get_or_insert_with(make_faces);
                    let mut picked = None;
                    for &(rel, hyphen) in cuts_buf.iter().rev() {
                        let cut = word_start + rel;
                        let extra = if hyphen { hyphen_w } else { 0.0 };
                        let mut c = 0usize;
                        if measure_span(text, word_start..cut, heading, bf, &mut c, ty, epoch, fonts, ts) + extra <= room {
                            picked = Some((cut, hyphen));
                            break;
                        }
                    }
                    picked
                } else {
                    None
                };
                match split {
                    Some((cut, hyphen)) => {
                        lines.push(LineSpan::new(start, cut, hyphen));
                        word_start = cut;
                        start = cut;
                        (used, end) = (0.0, start);
                        let bf = block_faces.get_or_insert_with(make_faces);
                        let mut c = 0usize;
                        word_width = measure_span(text, word_start..stop, heading, bf, &mut c, ty, epoch, fonts, ts);
                        word_dash = has_break_dash(&text[word_start..stop]);
                    }
                    None if end == start => {
                        used += gap + word_width;
                        end = stop;
                        break;
                    }
                    None => {
                        lines.push(LineSpan::new(start, end, false));
                        start = word_start;
                        if word_width <= width {
                            used = word_width;
                            end = stop;
                            break;
                        }
                        (used, end) = (0.0, start);
                    }
                }
            }
        }
        if w.hard() {
            lines.push(LineSpan::new(start, end, false));
            start = (stop + 1).min(len);
            (used, end) = (0.0, start);
        }
    }
    if end > start || lines.is_empty() {
        lines.push(LineSpan::new(start, end.max(start), false));
    }
    lines
}

fn stack_blocks(mut blocks: Vec<Laid>, ty: Type) -> Column {
    let mut tops = Vec::with_capacity(blocks.len());
    let mut height: f32 = 0.0;
    let mut last: f32 = 0.0;
    for i in 0..blocks.len() {
        if let Some(page) = ty.page {
            let used = height % page;
            if used > 0.5 && used + together(&blocks[i..], ty.line, page) > page + 0.5 {
                let start = height - used;
                height = start + page;
                if last < start - 0.5 {
                    height = start;
                    tops.iter_mut().for_each(|top: &mut f32| *top = top.min(start));
                }
            }
        }
        tops.push(height);
        let laid = &mut blocks[i];
        if let Some(page) = ty.page.filter(|_| laid.small) {
            laid.room = Some((page - height % page, page));
            let inked = laid.row_top(laid.lines.len().saturating_sub(1), ty.line) + small_line(ty.line);
            laid.height = (inked / ty.line).ceil() * ty.line + ty.line;
        } else {
            laid.room = None;
        }
        if laid.shape != Shape::Gap {
            last = height + laid.line_top(laid.last_line_start(), ty.line);
        }
        height += laid.height;
    }
    Column { blocks, tops, last }
}

/// The height at the start of `blocks` that a page holds whole: a picture with its caption, or a heading with the first line after it.
fn together(blocks: &[Laid], line: f32, page: f32) -> f32 {
    let mut height = 0.0;
    let mut shown = blocks.iter().filter(|laid| laid.height > 0.0).peekable();
    while let Some(laid) = shown.next() {
        let own = match laid.shape {
            Shape::Heading | Shape::Opening { .. } => laid.height,
            Shape::Picture { .. } | Shape::Missing { .. } => {
                let caption = shown.peek().filter(|next| next.small && next.align == Align::Center).map_or(0.0, |next| next.height - line);
                if height + laid.height + caption > page + 0.5 { laid.height } else { laid.height + caption }
            }
            Shape::Text { .. } | Shape::Gap => line,
        };
        if height > 0.0 && height + own > page + 0.5 {
            break;
        }
        height += own;
        if laid.shape != Shape::Heading {
            break;
        }
    }
    height
}

pub fn labels_next(book: &Book, chapter: usize) -> bool {
    let heading = |block: &Block| matches!(block.kind, Kind::Heading(_));
    let alone = |chapter: &Chapter| matches!(chapter.blocks.as_slice(), [only] if heading(only) && numbers_a_part(&only.text));
    let (Some(this), Some(next)) = (book.chapters.get(chapter), book.chapters.get(chapter + 1)) else { return false };
    alone(this) && !alone(next) && next.blocks.first().is_some_and(heading)
}

fn is_text(block: &Block) -> bool {
    matches!(block.kind, Kind::Para | Kind::Quote)
}

fn linked(block: &Block) -> bool {
    block.links.first().is_some_and(|link| link.range.start == 0) && block.links.last().is_some_and(|link| link.range.end == block.text.len())
}

fn opening_words(text: &str) -> usize {
    let mut spaces = text.match_indices(' ').map(|(at, _)| at);
    spaces.nth(2).unwrap_or(text.len()).min(text.find('\n').unwrap_or(text.len()))
}

pub const JOINER: char = '\u{2060}';
pub const BREAK: char = '\u{200b}';
pub const GAP: &str = "\u{200b} ";

fn compose_spans(text: &str, lines: &[LineSpan], caps: usize) -> Composed {
    let mut display = String::with_capacity(text.len() + text.len() / 5 + lines.len() * 2);
    let mut anchors = Vec::with_capacity(text.len() / 6 + 2);
    anchors.push((0, 0));
    let mut hyphens = Vec::new();
    let mut gaps = Vec::new();
    let mut note = |source: usize, shown: usize| {
        let (from, to) = anchors[anchors.len() - 1];
        if source - from != shown - to {
            anchors.push((source, shown));
        }
    };
    for (i, &line) in lines.iter().enumerate() {
        let lstart = line.start();
        let lend = line.end();
        note(lstart, display.len());
        let slice = &text[lstart..lend];
        if lstart >= caps {
            let bytes = slice.as_bytes();
            let len = bytes.len();
            let mut run_start = 0usize;
            let mut at = 0usize;
            while at < len {
                let b = bytes[at];
                if at > 0 && can_break(bytes, at) {
                    display.push_str(&slice[run_start..at]);
                    display.push(JOINER);
                    note(lstart + at, display.len());
                    run_start = at;
                }
                if b == b' ' {
                    if at > run_start {
                        display.push_str(&slice[run_start..at]);
                    }
                    display.push('\u{a0}');
                    at += 1;
                    note(lstart + at, display.len());
                    run_start = at;
                } else {
                    at += 1;
                }
            }
            if run_start < len {
                display.push_str(&slice[run_start..]);
            }
        } else {
            for (at, c) in slice.char_indices() {
                let source = lstart + at;
                let next_source = source + c.len_utf8();
                if at > 0 && can_break(slice.as_bytes(), at) {
                    display.push(JOINER);
                    note(source, display.len());
                }
                let start_shown = display.len();
                match c {
                    ' ' => display.push('\u{a0}'),
                    c if source < caps => display.extend(c.to_uppercase()),
                    c => display.push(c),
                }
                if source < caps {
                    let mut inner = display[start_shown..].char_indices();
                    inner.next();
                    for (rel, _) in inner {
                        note(next_source, start_shown + rel);
                    }
                }
                note(next_source, display.len());
            }
        }
        if line.hyphen() {
            hyphens.push(display.len()..display.len() + 1);
            display.push('-');
        }
        if let Some(&next) = lines.get(i + 1) {
            let between = &text[lend..next.start()];
            if between.contains('\n') || text[next.start()..].starts_with(is_mark) {
                display.push('\n');
            } else {
                // The widths can differ by a few pixels, so a wider gap keeps a short last line from going up.
                let gap = next.end() == text.len() || text[next.end()..].starts_with('\n');
                if gap {
                    display.push_str(GAP);
                } else if between.is_empty() && !line.hyphen() {
                    display.push(BREAK);
                }
                if !between.is_empty() {
                    display.push(' ');
                }
                if gap {
                    gaps.push(display.len() - 1);
                }
            }
        }
    }
    Composed { display, spans: Vec::new(), hyphens, gaps, anchors, links: Vec::new() }
}

/// Rune can end a line before `at`, inside a word.
fn can_break(text: &[u8], at: usize) -> bool {
    let (before, after) = text.split_at(at);
    let ends = |marks: &[&str]| marks.iter().any(|mark| before.ends_with(mark.as_bytes()));
    match after[0] {
        b'(' | b'[' | b'{' | b'<' if before[at - 1].is_ascii_punctuation() => true,
        0xE2 if after.starts_with("–".as_bytes()) || after.starts_with("—".as_bytes()) => true,
        b' ' => ends(&["-", "/", "‐", "–", "—"]),
        _ => ends(&["-", "/", "‐", "–", "—", "…", "?"]),
    }
}

/// A mark joins the space or dash before it, so a line cannot end there.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{64b}'..='\u{655}' | '\u{670}' | '\u{302a}'..='\u{302d}' | '\u{3099}'..='\u{309a}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{200c}' | '\u{200d}' | '\u{20d0}'..='\u{20ff}' | '\u{fe00}'..='\u{fe0f}' | '\u{fe20}'..='\u{fe2f}')
}

#[cfg(test)]
fn compose(text: &str, lines: &[Line], caps: usize) -> (Laid, Composed) {
    let spans: Vec<LineSpan> = lines.iter().map(|l| LineSpan::new(l.range.start, l.range.end, l.hyphen)).collect();
    let composed = compose_spans(text, &spans, caps);
    let laid = Laid { lines: spans, caps: caps as u32, ..Laid::bare(Shape::Gap, 0.0) };
    (laid, composed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_offsets_map_back_to_the_book() {
        let text = "like silent sentinels all";
        let lines = [Line { range: 0..15, hyphen: true }, Line { range: 15..25, hyphen: false }];
        let (laid, comp) = compose(text, &lines, 4);
        assert_eq!(comp.display, format!("LIKE\u{a0}silent\u{a0}sen-{GAP}tinels\u{a0}all"));
        assert_eq!(comp.hyphens, [17..18]);
        assert_eq!(laid.lines.iter().map(|l| l.start()).collect::<Vec<_>>(), [0, 15]);
        assert_eq!(comp.display_at(5), 6);
        assert_eq!(comp.source_at(6), 5);
        assert_eq!(comp.display_at(15), 18 + GAP.len());
        assert_eq!(comp.source_at(18 + GAP.len()), 15);
        assert_eq!(comp.source_at(17), 15);
        assert_eq!(comp.display_at(text.len()), comp.display.len());
        assert_eq!((laid.line_of(14), laid.line_of(15)), (0, 1));
    }

    #[test]
    fn a_dash_inside_a_line_cannot_end_it() {
        let text = "the Cenomanian-Turonian types—hard";
        let (_, comp) = compose(text, &[Line { range: 0..11, hyphen: true }, Line { range: 11..text.len(), hyphen: false }], 0);
        assert_eq!(comp.display, format!("the\u{a0}Cenoman-{GAP}ian-\u{2060}Turonian\u{a0}types\u{2060}—\u{2060}hard"));
        assert_eq!(comp.source_at(comp.display_at(15)), 15);
        assert_eq!(&text[15..], "Turonian types—hard");
        let dash = comp.display.find('—').unwrap();
        assert_eq!(&text[comp.source_at(dash)..comp.source_at(dash + '—'.len_utf8())], "—");
    }

    #[test]
    fn a_later_paragraph_of_a_list_item_stands_below_its_text() {
        let block = |text: &str, marker: usize, continues: bool| Block { text: text.into(), marker, continues, ..Block::default() };
        let picture = Block { kind: Kind::Image, ..Block::default() };
        let blocks = vec![block("9. One", 3, false), block("More", 0, true), block("10. Two", 4, false), picture, block("Last", 0, true), block("After", 0, false)];
        let book = Book { chapters: vec![Chapter { title: String::new(), blocks }], ..Book::default() };
        let ty = Type { family: "Literata", size: 18.0, line: 29.0, column: 500.0, justify: false, page: None, tallest: 600.0 };
        let column = Flow::new(ty, &book).column(&book, 0, &mut |_| None);
        let at = |i: usize| (column.blocks[i].hang, column.blocks[i].indent);
        assert!(at(0).0 > 0.0);
        assert_eq!([at(1), at(2), at(4)], [at(0); 3]);
        assert_eq!(at(5), (0.0, 0.0));

        let inner = Block { level: 1, ..block("• In", 4, false) };
        let blocks = vec![block("10. One", 4, false), inner.clone(), block("More", 0, true), inner, Block { kind: Kind::Image, ..Block::default() }, block("Last", 0, true)];
        let book = Book { chapters: vec![Chapter { title: String::new(), blocks }], ..Book::default() };
        let column = Flow::new(ty, &book).column(&book, 0, &mut |_| None);
        let at = |i: usize| (column.blocks[i].left, column.blocks[i].hang, column.blocks[i].indent);
        assert_eq!([at(2), at(5)], [at(0); 2]);
        assert!(at(1).0 > 0.0 && at(1).1 < at(0).1);
    }

    #[test]
    fn small_caps_always_map_back_to_utf8_boundaries() {
        for sample in ["Straße und aﬀb ﬃ", "ſa ıb ẚc ǰd"] {
            let (_, comp) = compose(sample, &[Line { range: 0..sample.len(), hyphen: false }], sample.len());
            for (d, _) in comp.display.char_indices().chain(std::iter::once((comp.display.len(), '\0'))) {
                let s = comp.source_at(d);
                assert!(sample.is_char_boundary(s), "{sample:?}: display {d} -> non-boundary {s}");
            }
        }
    }

    #[test]
    fn zero_page_height_does_not_overflow_page_counts() {
        let book = Book {
            chapters: vec![
                crate::book::Chapter { title: "1".into(), blocks: vec![Block { text: "One".into(), ..Block::default() }] },
                crate::book::Chapter { title: "2".into(), blocks: vec![Block { text: "Two".into(), ..Block::default() }] },
            ],
            ..Book::default()
        };
        let mut flow = Flow::new(Type { family: "Literata", size: 18.0, line: 29.0, column: 500.0, justify: false, page: None, tallest: 20.0 }, &book);
        flow.column(&book, 0, &mut |_| None);
        flow.column(&book, 1, &mut |_| None);
        assert_eq!(flow.page_counts(1, 500.0, 0.0, 18.0), (1, 2));
    }

    #[test]
    fn a_space_between_lines_stays_a_space() {
        let (_, comp) = compose("one two\nthree", &[Line { range: 0..3, hyphen: false }, Line { range: 4..7, hyphen: false }, Line { range: 8..13, hyphen: false }], 0);
        assert_eq!(comp.display, format!("one{GAP} two\nthree"));
        assert_eq!(comp.source_at(comp.display_at(4)), 4);
        assert_eq!(comp.source_at(comp.display_at(8)), 8);
        let parts: Vec<&str> = comp.parts(comp.display_at(1)..comp.display_at(6)).into_iter().map(|part| &comp.display[part]).collect();
        assert_eq!(parts, ["ne\u{200b} ", "tw"]);
        for (text, end) in [("one \u{301}x", 3), ("one \u{64e}x", 3), ("one-\u{301}x", 4)] {
            let (_, comp) = compose(text, &[Line { range: 0..end, hyphen: false }, Line { range: 4..7, hyphen: false }], 0);
            assert_eq!(comp.display, format!("{}\n{}", &text[..end], &text[4..]));
            assert_eq!(comp.source_at(comp.display_at(4)), 4);
        }
    }

    #[test]
    fn rune_draws_the_lines_that_ribbon_plans() {
        let texts = [
            "He was well…perhaps not quite so bad, and the “I…I cannot” of it …and then what?why not and so on to the end.",
            "We saw a rise of 10%-20% in one year, and $5-$10 in the year--1850, with (pre-)history and -5 or (-5) degrees.",
            "“But I never meant to—” she began, and he said—“go away”—to her. It was “that\u{2060}—” or “—never!” and no more.",
            "See the note.[12] and the (first).(second) at x/y or a café–bar, and a well-known half-brother—not re-elected.",
        ];
        let blocks = [false, true].into_iter().flat_map(|quote| texts.map(|text| Block { kind: if quote { Kind::Quote } else { Kind::Para }, small: quote, text: text.into(), ..Block::default() })).collect();
        let book = Book { chapters: vec![Chapter { title: String::new(), blocks }], ..Book::default() };
        let mut window = TextSystem::new(crate::theme::FONTS, crate::theme::FAMILIES);
        for column in 200..500 {
            let ty = Type { family: "Literata", size: 18.0, line: 29.0, column: column as f32, justify: true, page: None, tallest: 667.0 };
            let laid = Flow::new(ty, &book).column(&book, 0, &mut |_| None);
            for (laid, block) in laid.blocks.iter().zip(&book.chapters[0].blocks) {
                let shown = laid.composed(block);
                let planned: Vec<usize> = laid.lines.iter().map(|line| shown.display_at(line.start())).collect();
                let (font, width) = if laid.small { (ty.caption(), ty.column - 2.0 * ty.indent()) } else { (ty.body(), ty.column) };
                let layout = window.layout_rich(&shown.display, &[], font, 1.0, Some(width));
                let drawn: Vec<usize> = layout.lines().map(|line| line.text_range().start).collect();
                assert_eq!(planned, drawn, "{column} {:?}", shown.display);
                assert!(layout.width() <= width + 0.5, "{column} {:?} is {} wide", shown.display, layout.width());
            }
        }
    }

    #[test]
    fn the_opening_capitals_cover_three_words() {
        assert_eq!(opening_words("Call me Ishmael. Some years ago"), 16);
        assert_eq!(opening_words("Two words"), 9);
    }

    #[test]
    fn fast_font_metrics_match_full_text_shaping() {
        let samples = [
            "Ishmael,",
            "AVATAR",
            "Water",
            "fifty",
            "offline",
            "café",
            "—never",
            "sentinels",
            "To-day.",
            "Chief",
            "night.”",
            "Webster’s",
            "“While",
            "Usher\u{2060}—threadbare",
            "of",
            "from",
            "afterwards)",
            "naïve",
            "\u{301}x",
            "\u{301})",
            "\u{200d}y",
            "\u{1e922}\u{1e925}\u{1e929}\u{1e92e}",
            "\u{10900}\u{10901}\u{10902}",
        ];
        let mut ts = TextSystem::new(crate::theme::FONTS, crate::theme::FAMILIES);
        for family in ["Literata", "Newsreader", "Inter"] {
            let style = TextStyle { line_height: 29.0, ..TextStyle::new(18.0, 400.0) }.family(Family::Named(family));
            let mut metrics = FontMetrics::new(&mut ts, style);
            let mut warmed = FontMetrics::new(&mut ts, style);
            warmed.prewarm_words(&mut ts, &samples);
            for word in samples {
                let exact = rune::text::measure(word, &[], style, None).0;
                for fast in [metrics.measure(&mut ts, word), warmed.measure(&mut ts, word)] {
                    assert!((fast - exact).abs() < 0.1, "{family} {word:?}: fast={fast} exact={exact}");
                }
            }
        }
    }

    #[test]
    fn lines_break_by_the_widths_of_the_font_on_the_page() {
        let text = "Call me Ishmael. Some years ago—never mind how long precisely—having little or no money in my purse, and nothing particular to interest me on shore, I thought I would sail about a little and see the watery part of the world. ".repeat(4);
        let book = Book { chapters: vec![Chapter { title: String::new(), blocks: vec![Block { text: text.trim().into(), ..Block::default() }] }], ..Book::default() };
        let mut window = TextSystem::new(crate::theme::FONTS, crate::theme::FAMILIES);
        let mut lines = |family| {
            let ty = Type { family, size: 18.0, line: 29.0, column: 520.0, justify: true, page: None, tallest: 667.0 };
            let lines = Flow::new(ty, &book).column(&book, 0, &mut |_| None).blocks[0].lines.clone();
            window.follow_full_faces();
            for line in &lines {
                let shown = format!("{}{}", &text[line.start()..line.end()], if line.hyphen() { "-" } else { "" });
                let width = window.measure(&shown, ty.body(), 1.0).0;
                assert!(width <= ty.column, "{family} {shown:?} is {width} wide");
            }
            lines
        };
        let newsreader = lines("Newsreader");
        assert_ne!(lines("Literata"), newsreader);

        let mut embedded = include_bytes!("../../assets/fonts/Newsreader.ttf").to_vec();
        for (name, other) in [(b"Newsreader".to_vec(), b"Newsreadex".to_vec()), ("Newsreader".bytes().flat_map(|b| [0, b]).collect(), "Newsreadex".bytes().flat_map(|b| [0, b]).collect())] {
            while let Some(at) = embedded.windows(name.len()).position(|part| part == name) {
                embedded[at..at + name.len()].copy_from_slice(&other);
            }
        }
        assert_eq!(rune::text::add_font(embedded), ["Newsreadex"]);
        assert_eq!(lines("Newsreadex"), newsreader);
    }

    #[test]
    fn a_picture_that_cannot_be_read_leaves_a_message() {
        let picture = |alt: &str| Block { kind: Kind::Image, text: alt.into(), image: Some("map.svg".into()), ..Block::default() };
        let book = Book { chapters: vec![Chapter { title: String::new(), blocks: vec![picture("A map\n of the island"), picture(""), picture(&"é map ".repeat(900))] }], ..Book::default() };
        let ty = Type { family: "Literata", size: 18.0, line: 29.0, column: 652.0, justify: true, page: None, tallest: 667.0 };
        let mut flow = Flow::new(ty, &book);
        for ty in [ty, Type { line: 40.0, ..ty }] {
            flow.retype(ty, &book);
            let column = flow.column(&book, 0, &mut |_| None);
            assert_eq!(column.blocks[0].shape, Shape::Missing { words: "Ribbon cannot show this picture: A map of the island".into() });
            assert_eq!(column.blocks[1].shape, Shape::Missing { words: "Ribbon cannot show this picture.".into() });
            assert_eq!(column.blocks[0].height, 3.0 * ty.line);
            assert!(column.blocks[2].height < ty.tallest);
        }
    }

    #[test]
    fn a_picture_after_a_full_page_leaves_no_empty_page() {
        let text = |rows: usize| Block { text: vec!["whale"; rows].join("\n"), paragraph: true, ..Block::default() };
        let picture = || Block { kind: Kind::Image, image: Some("map.png".into()), ..Block::default() };
        let ty = Type { family: "Literata", size: 18.0, line: 29.0, column: 652.0, justify: true, page: Some(290.0), tallest: 290.0 };
        for (rows, tops) in [(10, [0.0, 290.0, 290.0]), (9, [0.0, 290.0, 290.0]), (11, [0.0, 348.0, 580.0])] {
            let blocks = vec![text(rows), Block { kind: Kind::Break, ..Block::default() }, picture()];
            let book = Book { chapters: vec![Chapter { title: String::new(), blocks }], ..Book::default() };
            assert_eq!(Flow::new(ty, &book).column(&book, 0, &mut |_| Some((600.0, 400.0))).tops, tops, "{rows}");
        }
    }

    #[test]
    fn a_page_holds_whole_lines_of_small_text() {
        let ty = Type { family: "Literata", size: 18.0, line: 29.0, column: 652.0, justify: true, page: Some(638.0), tallest: 638.0 };
        let text = |rows: usize, small: bool| Block { text: vec!["whale"; rows].join("\n"), small, ..Block::default() };
        for before in 0..25 {
            let book = Book { chapters: vec![Chapter { title: String::new(), blocks: vec![text(before.max(1), false), text(60, true), text(1, false)] }], ..Book::default() };
            let mut flow = Flow::new(Type { page: Some(580.0), ..ty }, &book);
            flow.column(&book, 0, &mut |_| None);
            flow.retype(ty, &book);
            let column = flow.column(&book, 0, &mut |_| None);
            let small = &column.blocks[1];
            let mut last = f32::MIN;
            for row in 0..60 {
                let top = column.tops[1] + small.row_top(row, 29.0);
                assert!(top % 638.0 + 23.0 <= 638.0, "{before} {row}");
                assert!(top >= last + 23.0);
                assert_eq!(column.at(top, 29.0), (1, row * 6));
                last = top;
            }
            assert!(column.tops[2] >= last + 23.0 + 29.0);
            let shown: f32 = (0..column.pages(638.0)).filter_map(|page| small.part(page as f32 * 638.0 - column.tops[1], (page + 1) as f32 * 638.0 - column.tops[1], 29.0)).map(|(_, height, _)| height).sum();
            assert_eq!(shown, 60.0 * 23.0);
        }
    }

    #[test]
    fn the_height_of_a_title_follows_its_italic_and_its_hanging_indent() {
        let ty = Type { family: "Literata", size: 18.0, line: 29.0, column: 520.0, justify: true, page: None, tallest: 667.0 };
        let height = |text: &str, italic: bool, hang: f32, column: f32| {
            let marks = if italic { vec![Mark { range: 0..text.len(), italic: true, bold: false }] } else { Vec::new() };
            let title = Block { kind: Kind::Heading(1), text: text.into(), marks, hang, ..Block::default() };
            let book = Book { chapters: vec![Chapter { title: String::new(), blocks: vec![title] }], ..Book::default() };
            let mut flow = Flow::new(ty, &book);
            flow.column(&book, 0, &mut |_| None);
            flow.retype(Type { column, ..ty }, &book);
            flow.column(&book, 0, &mut |_| None).blocks[0].height
        };
        let love = "What We Talk About When We Talk About Love";
        assert_eq!((height(love, false, 0.0, 521.0), height(love, true, 0.0, 521.0)), (203.0, 145.0));
        let band = "The Adventure of the Speckled Band";
        assert_eq!((height(band, false, 0.0, 700.0), height(band, true, 0.0, 700.0)), (145.0, 87.0));
        assert_eq!((height(band, false, 0.0, 800.0), height(band, false, 2.0, 800.0)), (87.0, 87.0));
    }

    #[test]
    fn a_list_inside_a_list_stands_further_in() {
        let item = |text: &str, level: usize, kind: Kind| Block { kind, text: text.into(), marker: text.find(' ').unwrap() + 1, level, ..Block::default() };
        let ty = Type { family: "Literata", size: 18.0, line: 29.0, column: 652.0, justify: true, page: None, tallest: 667.0 };
        for kind in [Kind::Para, Kind::Quote] {
            let blocks = vec![item("9. Plan", 0, kind), item("• Sort", 1, kind), item("• Draft", 2, kind), item("10. Write", 0, kind)];
            let book = Book { chapters: vec![Chapter { title: String::new(), blocks }], ..Book::default() };
            let column = Flow::new(ty, &book).column(&book, 0, &mut |_| None);
            assert_eq!(column.blocks.iter().map(|laid| laid.left).collect::<Vec<_>>(), [0.0, 27.0, 54.0, 0.0]);
            assert_eq!(column.blocks[0].hang, column.blocks[3].hang);
            assert!(column.blocks[1].hang < column.blocks[0].hang);
        }
    }

    #[test]
    fn a_heading_stays_with_the_text_after_it() {
        let text = |rows: usize| Block { text: vec!["whale"; rows].join("\n"), ..Block::default() };
        let heading = || Block { kind: Kind::Heading(3), text: "Whales".into(), ..Block::default() };
        let picture = || Block { kind: Kind::Image, image: Some("map.png".into()), ..Block::default() };
        let caption = || Block { small: true, align: Align::Center, ..text(1) };
        let ty = Type { family: "Literata", size: 18.0, line: 29.0, column: 652.0, justify: true, page: Some(290.0), tallest: 290.0 };
        for (blocks, tops) in [
            (vec![text(7), heading(), text(3)], [0.0, 203.0, 261.0]),
            (vec![text(8), heading(), text(3)], [0.0, 290.0, 348.0]),
            (vec![text(6), heading(), heading(), text(3)], [0.0, 290.0, 348.0]),
            (vec![text(3), heading(), picture()], [0.0, 290.0, 348.0]),
            (vec![text(5), picture(), caption()], [0.0, 290.0, 435.0]),
            (vec![text(4), picture(), caption()], [0.0, 116.0, 261.0]),
        ] {
            let book = Book { chapters: vec![Chapter { title: String::new(), blocks }], indented: true, ..Book::default() };
            assert_eq!(Flow::new(ty, &book).column(&book, 0, &mut |_| Some((300.0, 100.0))).tops[..3], tops);
        }
    }

    #[test]
    fn a_very_thin_picture_keeps_a_visible_size() {
        let picture = Block { kind: Kind::Image, image: Some("rule.png".into()), ..Block::default() };
        let book = Book { chapters: vec![Chapter { title: String::new(), blocks: vec![picture] }], ..Book::default() };
        let ty = Type { family: "Literata", size: 18.0, line: 29.0, column: 652.0, justify: true, page: None, tallest: 667.0 };
        for (size, shown) in [((1400.0, 1.0), (652.0, 1.0)), ((1.0, 1400.0), (1.0, 609.0))] {
            let column = Flow::new(ty, &book).column(&book, 0, &mut |_| Some(size));
            assert_eq!(column.blocks[0].shape, Shape::Picture { name: "rule.png".into(), width: shown.0, height: shown.1 });
        }
    }

    #[test]
    fn web_links_open_in_any_letter_case() {
        let target = |href: &str| link_target(&crate::book::html::Link { range: 0..1, href: href.into(), to: None });
        assert_eq!(target("HTTP://www.example.com/A").as_deref(), Some("web:HTTP://www.example.com/A"));
        assert_eq!(target(" https://example.com\n").as_deref(), Some("web:https://example.com"));
        assert_eq!(target("Mailto:a@b.com").as_deref(), Some("web:Mailto:a@b.com"));
        for other in ["javascript:x", "http:x", "é", "ch2.xhtml"] {
            assert_eq!(target(other), None);
        }
    }

    #[test]
    fn a_piece_leaves_the_same_widths_as_the_full_chapter() {
        rune::text::add_font(include_bytes!("../../assets/fonts/Literata.ttf").to_vec());
        let para = |text: &str| Block { text: text.into(), ..Block::default() };
        let opening = [Block { kind: Kind::Heading(1), text: "Chapter 1".into(), ..Block::default() }, para("Pedestrians in the vicinity of London may recollect it.")];
        let rest = vec![para("They take care of the ships, the barques and the jolly schooners."); 300];
        let last = [para("PEDESTRIANS IN THE STATION LONDON ROADS WATER LONDON")];
        let book = Book { chapters: vec![Chapter { title: String::new(), blocks: [&opening[..], &rest, &last].concat() }], indented: true, ..Book::default() };
        // The capitals of the opening have a size of 15 when the text has a size of 19.
        let widths = |full: bool| {
            let mut flow = Flow::new(Type { family: "Literata", size: 18.0, line: 29.0, column: 520.0, justify: true, page: None, tallest: 700.0 }, &book);
            for size in [18.0, 19.0, 15.0] {
                flow.retype(Type { size, ..flow.ty }, &book);
                if full {
                    let blocks = &book.chapters[0].blocks;
                    flow.lay(0, blocks, 0..blocks.len(), &mut |_| None);
                } else {
                    flow.around(&book, 0, 302, &mut |_| None);
                }
            }
            let blocks = book.chapters[0].blocks.len();
            let part = if full { 0..blocks } else { 4 * PIECE..blocks };
            flow.measured[0][&part].words.iter().rev().take(8).map(|word| word.width).collect::<Vec<_>>()
        };
        // Each thread has its own tables. If another test adds a font at the same time, the widths are measured again.
        let [full, piece] = loop {
            let fonts = rune::text::font_epoch();
            let both = [true, false].map(|full| std::thread::scope(|s| s.spawn(|| widths(full)).join().unwrap()));
            if rune::text::font_epoch() == fonts {
                break both;
            }
        };
        assert_eq!(full, piece);
    }

    #[test]
    fn a_long_chapter_in_pieces_is_the_same_as_in_one_pass() {
        rune::text::add_font(include_bytes!("../../assets/fonts/Literata.ttf").to_vec());
        let para = |text: &str| Block { text: format!("{text}, and then some more words that run onto a second line."), paragraph: true, ..Block::default() };
        let item = |marker: &str| Block { marker: marker.len(), ..para(&format!("{marker}An item")) };
        let picture = |name: &str| Block { kind: Kind::Image, image: Some(name.into()), ..Block::default() };
        let heading = Block { kind: Kind::Heading(3), text: "A heading".into(), align: Align::Center, ..Block::default() };
        let verse = Block { align: Align::Center, small: true, ..para("A line of verse") };
        let quote = Block { kind: Kind::Quote, ..para("A quote") };
        let cycle = [
            para("Plain text"),
            item("9. "),
            item("1000. "),
            quote.clone(),
            Block { align: Align::End, ..para("The name under a quote") },
            Block { hang: 2.0, spaced: true, ..para("A hung entry") },
            heading.clone(),
            Block { kind: Kind::Break, ..Block::default() },
            para("The first words"),
            picture("plate"),
            verse.clone(),
        ];
        // 11 blocks and a piece have no common factor, so 11 pieces put each pair of neighbours on a cut.
        let mixed = cycle.iter().cycle().take(11 * PIECE).cloned().collect();
        let list = (1..=300).map(|n| item(&format!("{n}. "))).collect();
        let poem = [vec![heading.clone(); 2], vec![verse; 100], vec![heading.clone()], vec![quote; 200]].concat();
        let plates = [vec![heading], vec![picture("missing"); 100], vec![para("The first words"); 200]].concat();
        let base = Type { family: "Literata", size: 18.0, line: 29.0, column: 520.0, justify: true, page: None, tallest: 700.0 };
        let size = &mut |name: &str| (name == "plate").then_some((900.0, 600.0));
        for blocks in [mixed, list, poem, plates] {
            for indented in [true, false] {
                let book = Book { chapters: vec![Chapter { title: String::new(), blocks: Vec::clone(&blocks) }], indented, ..Book::default() };
                let mut pieces = Flow::new(base, &book);
                for ty in [base, Type { column: 300.0, ..base }, Type { size: 20.0, line: 32.0, ..base }] {
                    pieces.retype(ty, &book);
                    pieces.around(&book, 0, 150, size);
                    let whole = Flow::new(ty, &book).lay(0, &blocks, 0..blocks.len(), size);
                    let column = pieces.column(&book, 0, size);
                    assert_eq!(column.blocks.len(), whole.len());
                    for (i, (a, b)) in column.blocks.iter().zip(&whole).enumerate() {
                        assert_eq!(format!("{a:?}"), format!("{b:?}"), "block {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn retype_matches_fresh_layout_across_width_height_justify_and_size() {
        let book = Book {
            chapters: vec![crate::book::Chapter {
                title: "Loomings".into(),
                blocks: vec![
                    Block { kind: Kind::Heading(2), text: "Chapter 1\nLoomings".into(), ..Block::default() },
                    Block {
                        kind: Kind::Para,
                        text: "Call me Ishmael. Some years ago—never mind how long precisely—having little or no money in my purse, and nothing particular to interest me on shore, I thought I would sail about a little and see the watery part of the world.".into(),
                        marks: vec![crate::book::Mark { range: 17..31, italic: true, bold: false }],
                        paragraph: true,
                        ..Block::default()
                    },
                    Block {
                        kind: Kind::Heading(3),
                        text: "A note on Moby-Dick and whales".into(),
                        marks: vec![crate::book::Mark { range: 10..19, italic: true, bold: false }],
                        ..Block::default()
                    },
                    Block {
                        kind: Kind::Para,
                        text: "12. A numbered list item that is long enough to wrap onto a second line cleanly.".into(),
                        links: vec![crate::book::html::Link { range: 0..3, href: "#n12".into(), to: Some((0, 0)) }],
                        marker: 4,
                        paragraph: true,
                        ..Block::default()
                    },
                    Block {
                        kind: Kind::Para,
                        text: "Hanging paragraph after a spaced break, long enough to wrap onto more than one line.".into(),
                        hang: 2.0,
                        spaced: true,
                        paragraph: true,
                        ..Block::default()
                    },
                ],
            }],
            indented: true,
            ..Book::default()
        };
        let base = Type { family: "Literata", size: 18.0, line: 29.0, column: 520.0, justify: true, page: Some(667.0), tallest: 667.0 };
        let mut reused = Flow::new(base, &book);
        let _ = reused.column(&book, 0, &mut |_| None);
        for next in [
            Type { column: 440.0, ..base },
            Type { page: Some(725.0), column: 440.0, ..base },
            Type { page: None, column: 440.0, ..base },
            Type { justify: false, column: 440.0, ..base },
            Type { size: 20.0, line: 32.0, ..base },
        ] {
            reused.retype(next, &book);
            let mut fresh = Flow::new(next, &book);
            let a = reused.column(&book, 0, &mut |_| None);
            let b = fresh.column(&book, 0, &mut |_| None);
            assert_eq!(a.tops, b.tops);
            assert_eq!(a.last, b.last);
            assert_eq!(a.blocks.len(), b.blocks.len());
            for (i, (la, lb)) in a.blocks.iter().zip(&b.blocks).enumerate() {
                assert_eq!(la.lines, lb.lines);
                assert_eq!(la.height, lb.height);
                assert_eq!(la.air, lb.air);
                assert_eq!(la.hang, lb.hang);
                assert_eq!(la.marker, lb.marker);
                assert_eq!(la.marker_link, lb.marker_link);
                let ca = la.composed(&book.chapters[0].blocks[i]);
                let cb = lb.composed(&book.chapters[0].blocks[i]);
                assert_eq!(ca.display, cb.display);
                assert_eq!(ca.spans, cb.spans);
                assert_eq!(ca.links, cb.links);
            }
        }
    }
}
