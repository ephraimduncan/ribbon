//! Reading a book: where the reader is, how the page looks, and what has been marked.

pub mod flow;
pub mod lines;
pub mod view;

use crate::bible::{self, Bible};
use crate::book::{Book, Kind, count_words, html::{find_ascii_ci, find_byte, find_byte2}, roman};
use crate::hash::{FastHasher, FastMap};
use crate::library::Library;
use crate::library::db::{self, BookRow, Bookmark, Highlight, Pen, Place, Read, Reading, Stroke, Tint};
use crate::library::search::has_special_ascii_lower;
use crate::theme::Palette;
use flow::{Column, Flow, Type};
use rune::{Pixels, TextEdit, TextSelection, Tx, Waker};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock, mpsc::Sender};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Paper {
    White,
    Paper,
    Dusk,
    Night,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Font {
    Literata,
    Newsreader,
    Inter,
    /// The typeface the book's publisher put in the file.
    Publisher,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Step {
    Less,
    Normal,
    More,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Layout {
    Pages,
    Scroll,
    AutoScroll,
}

/// How the reader has set the page.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub paper: Paper,
    pub font: Font,
    /// Type size in points, 12 to 26.
    pub size: f32,
    pub spacing: Step,
    pub margins: Step,
    pub layout: Layout,
    pub justify: bool,
}

impl Default for Look {
    fn default() -> Look {
        Look { paper: Paper::White, font: Font::Literata, size: 18.0, spacing: Step::Normal, margins: Step::Normal, layout: Layout::Scroll, justify: true }
    }
}

pub const SIZES: (f32, f32) = (12.0, 26.0);

impl Look {
    pub fn palette(&self) -> Palette {
        match self.paper {
            Paper::White => Palette::day(),
            Paper::Paper => Palette::paper(),
            Paper::Dusk => Palette::dusk(),
            Paper::Night => Palette::night(),
        }
    }

    /// Line height in whole points: 29 for 18-point type at normal spacing.
    pub fn line(&self) -> f32 {
        let ratio = match self.spacing {
            Step::Less => 1.42,
            Step::Normal => 29.0 / 18.0,
            Step::More => 1.85,
        };
        (self.size * ratio).round()
    }

    /// The share of the window's width that each side margin takes.
    fn margin(&self) -> f32 {
        match (self.pages(), self.margins) {
            (true, Step::Less) => 0.04,
            (true, Step::Normal) => 152.0 / 1440.0,
            (true, Step::More) => 0.17,
            (false, Step::Less) => 0.05,
            (false, Step::Normal) => 0.16,
            (false, Step::More) => 0.25,
        }
    }

    pub fn pages(&self) -> bool {
        self.layout == Layout::Pages
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Panel {
    Contents,
    Bookmarks,
    Highlights,
    Search,
}

/// The toolbar shows when the pointer nears the top edge and hides two seconds after it leaves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Bar {
    Hidden,
    Shown,
    /// Still shown; hides at this time on the frame clock.
    Leaving(f64),
}

pub const BAR_HEIGHT: f32 = 52.0;
const BAR_LINGER: f64 = 2.0;

/// The text the reader has just selected.
#[derive(Clone, Debug, PartialEq)]
pub struct Picked {
    pub start: Place,
    pub end: Place,
    pub text: String,
}

pub struct NoteDraft {
    pub highlight: i64,
    pub edit: TextEdit,
}

pub struct Found {
    pub place: Place,
    pub label: String,
    pub snippet: String,
}

/// The shape of the paged layout in a window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spread {
    /// Pages side by side: two, or one in a narrow window.
    pub pages: usize,
    pub margin: f32,
    pub gap: f32,
    pub column: f32,
    /// Height of the text on a page: a whole number of lines.
    pub height: f32,
}

pub const HEAD: f32 = 72.0;
pub const BODY_TOP: f32 = 40.0;
pub const FOOT: f32 = 90.0;
pub const PAGE_GAP: f32 = 96.0;
pub const SIDE: f32 = 320.0;
/// The least width that the panels leave to the book.
const BOOK_LEAST: f32 = 360.0;
/// Where the scroll layout's first line sits under the toolbar's band.
pub const SCROLL_TOP: f32 = 60.0;

pub struct Reader {
    pub row: BookRow,
    pub book: Book,
    pub look: Look,
    pub flow: RefCell<Flow>,
    pub place: Place,
    pub bar: Bar,
    pub panel: Option<Panel>,
    pub appearance: bool,
    pub bible: Bible,
    pub highlights: Vec<Highlight>,
    /// The colour and the stroke of the next highlight: those of the last one made.
    pub pen: Pen,
    pub bookmarks: Vec<Bookmark>,
    pub picked: Option<Picked>,
    pub note: Option<NoteDraft>,
    /// The highlight that was pressed, whose menu shows.
    pub marked: Option<i64>,
    /// The last of the book is on screen in the scroll layout, where no more can scroll up.
    pub ended: bool,
    /// The picture opened to fill the window, by its name in the book's file.
    pub zoomed: Option<String>,
    /// Only the text shows. The window goes to full screen when this starts, and back when it stops.
    pub zen: bool,
    /// Highlights made in this sitting, newest last, for ⌘Z.
    pub undo: Vec<i64>,
    pub find: TextEdit,
    pub found: Vec<Found>,
    pub auto: bool,
    /// How far a swipe has dragged the page sideways.
    pub swipe: f32,
    /// The window's size as the view last saw it.
    pub window: Cell<(f32, f32)>,
    pub scroll: Rc<Cell<f32>>,
    /// A place the scroll layout must move to once it is on screen.
    pub jump: Option<Place>,
    /// The first row of each chapter in the scroll layout, which lists every block of the book.
    pub starts: Vec<usize>,
    total_rows: usize,
    /// Prefix sums of text bytes by chapter (`len = chapters.len() + 1`).
    chapter_byte_prefix: Vec<usize>,
    /// Prefix sums of text bytes within each chapter (`len = blocks.len() + 1`).
    block_byte_prefix: Vec<Vec<usize>>,
    /// Words from each block to the end of its chapter (`len = blocks.len() + 1`).
    chapter_words_after: Vec<Vec<usize>>,
    /// Pre-parsed `(number, name)` for every TOC entry, plus formatted labels.
    pub toc_parsed: Vec<(Option<u32>, String)>,
    pub toc_has_numbers: bool,
    toc_labels: Vec<String>,
    toc_sorted: bool,
    publisher: Option<&'static str>,
    /// The words in the book, counted once.
    words: usize,
    /// When the reader last moved through the book, and how far through it was then.
    moved: Cell<(i64, f64)>,
    last_tick: f64,
    pictures: RefCell<Pictures>,
    waker: Option<Waker>,
}

/// The book's pictures: how large each one is, and the few most lately shown as pixels.
#[derive(Default)]
struct Pictures {
    sizes: FastMap<String, Option<(f32, f32)>>,
    shown: Vec<(String, Pixels)>,
}

/// Decoded pictures kept at once. A page shows a few; an atlas has hundreds.
const PICTURES_KEPT: usize = 16;

fn picture_worker() -> &'static Sender<Box<dyn FnOnce() + Send>> {
    static WORKER: OnceLock<Sender<Box<dyn FnOnce() + Send>>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let rx = Arc::new(Mutex::new(rx));
        for _ in 0..2 {
            let rx = rx.clone();
            std::thread::spawn(move || loop {
                let job = {
                    let Ok(guard) = rx.lock() else { return };
                    guard.recv().ok()
                };
                let Some(job) = job else { return };
                job();
            });
        }
        tx
    })
}

/// Registers a publisher font once by content hash so re-opening a book never bumps `font_epoch`.
fn register_publisher_font(bytes: &[u8]) -> Option<&'static str> {
    thread_local! {
        static REGISTERED: RefCell<FastMap<(usize, u64), Option<&'static str>>> = RefCell::new(FastMap::default());
    }
    let mut hasher = FastHasher::default();
    bytes.hash(&mut hasher);
    let key = (bytes.len(), hasher.finish());
    REGISTERED.with_borrow_mut(|cache| {
        if let Some(&known) = cache.get(&key) {
            return known;
        }
        let family = rune::text::add_font(bytes.to_vec()).into_iter().next().map(family_name);
        cache.insert(key, family);
        family
    })
}

/// A family name kept for the life of the app, as Rune's text styles ask for.
fn family_name(name: String) -> &'static str {
    thread_local!(static NAMES: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) });
    NAMES.with_borrow_mut(|names| match names.iter().find(|n| **n == name) {
        Some(known) => known,
        None => {
            let kept: &'static str = Box::leak(name.into_boxed_str());
            names.push(kept);
            kept
        }
    })
}

impl Reader {
    pub fn new(lib: &Library, row: BookRow, book: Book, place: Place, waker: Option<Waker>) -> Reader {
        let mut look: Look = lib.db.setting("look").and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
        look.size = if look.size.is_finite() { look.size.clamp(SIZES.0, SIZES.1) } else { Look::default().size };
        let publisher = book.fonts.iter().find_map(|bytes| register_publisher_font(bytes));
        let mut starts = Vec::with_capacity(book.chapters.len());
        let mut chapter_bytes = Vec::with_capacity(book.chapters.len());
        let mut chapter_byte_prefix = Vec::with_capacity(book.chapters.len() + 1);
        let mut block_byte_prefix = Vec::with_capacity(book.chapters.len());
        let mut chapter_words_after = Vec::with_capacity(book.chapters.len());
        let mut total_rows = 0usize;
        let mut total_bytes = 0usize;
        let mut total_words = 0usize;
        chapter_byte_prefix.push(0);
        for chapter in &book.chapters {
            starts.push(total_rows);
            total_rows += chapter.blocks.len();
            let mut b_bytes = Vec::with_capacity(chapter.blocks.len() + 1);
            let mut b_words = Vec::with_capacity(chapter.blocks.len() + 1);
            let mut c_bytes = 0usize;
            b_bytes.push(0);
            for b in &chapter.blocks {
                c_bytes += b.text.len();
                b_bytes.push(c_bytes);
                b_words.push(count_words(&b.text));
            }
            // Convert block word counts into suffix sums so words remaining from block `i` is O(1).
            b_words.push(0);
            for i in (0..chapter.blocks.len()).rev() {
                b_words[i] += b_words[i + 1];
            }
            total_words += b_words[0];
            total_bytes += c_bytes;
            chapter_bytes.push(c_bytes);
            chapter_byte_prefix.push(total_bytes);
            block_byte_prefix.push(b_bytes);
            chapter_words_after.push(b_words);
        }
        let toc_parsed: Vec<(Option<u32>, String)> = book.toc.iter().map(|entry| numbered(&entry.title)).collect();
        let toc_has_numbers = toc_parsed.iter().any(|(n, _)| n.is_some());
        let toc_labels: Vec<String> = toc_parsed
            .iter()
            .map(|(n, rest)| match n {
                Some(n) if rest.is_empty() => format!("Chapter {n}"),
                Some(n) => format!("Chapter {n}, {rest}"),
                None => rest.clone(),
            })
            .collect();
        let toc_sorted = book.toc.windows(2).all(|w| (w[0].chapter, w[0].block) <= (w[1].chapter, w[1].block));
        let pen = lib.db.setting("pen").and_then(|pen| {
            let (tint, stroke) = pen.split_once(',')?;
            Some((*Tint::ALL.get(tint.parse::<usize>().ok()?)?, *Stroke::ALL.get(stroke.parse::<usize>().ok()?)?))
        });
        let init_window = (1440.0f32, 900.0f32);
        let bible = Bible::new(&lib.db);
        let init_bible = if bible.open { bible.width.clamp(bible::NARROWEST, (init_window.0 - BOOK_LEAST).max(bible::NARROWEST)).round() } else { 0.0 };
        let init_ty = type_for(&look, publisher, init_window, false, init_bible);
        let mut reader = Reader {
            highlights: lib.db.highlights(Some(row.id)).unwrap_or_default(),
            pen: pen.unwrap_or_default(),
            words: total_words,
            moved: Cell::new((crate::state::now(), row.progress)),
            bookmarks: lib.db.bookmarks(row.id).unwrap_or_default(),
            bible,
            flow: RefCell::new(Flow::with_chapter_bytes(init_ty, &book, chapter_bytes)),
            row,
            book,
            look,
            place,
            bar: Bar::Hidden,
            panel: None,
            appearance: false,
            picked: None,
            note: None,
            marked: None,
            ended: false,
            zoomed: None,
            zen: false,
            undo: Vec::new(),
            find: TextEdit::new(""),
            found: Vec::new(),
            auto: false,
            swipe: 0.0,
            window: Cell::new(init_window),
            scroll: Rc::new(Cell::new(0.0)),
            jump: Some(place),
            starts,
            total_rows,
            chapter_byte_prefix,
            block_byte_prefix,
            chapter_words_after,
            toc_parsed,
            toc_has_numbers,
            toc_labels,
            toc_sorted,
            publisher,
            last_tick: 0.0,
            pictures: RefCell::default(),
            waker,
        };
        reader.place = reader.clamp_place(reader.place);
        reader.jump = Some(reader.place);
        reader
    }

    fn clamp_place(&self, place: Place) -> Place {
        let Some(chapter) = self.book.chapters.len().checked_sub(1).map(|last| place.chapter.min(last)) else {
            return Place::default();
        };
        let blocks = &self.book.chapters[chapter].blocks;
        let block = blocks.len().checked_sub(1).map_or(0, |last| place.block.min(last));
        let offset = blocks.get(block).map_or(0, |b| place.offset.min(b.text.len()));
        Place { chapter, block, offset }
    }

    pub fn has_publisher_font(&self) -> bool {
        self.publisher.is_some()
    }

    pub fn family(&self, font: Font) -> &'static str {
        match font {
            Font::Literata => "Literata",
            Font::Newsreader => "Newsreader",
            Font::Inter => "Inter",
            Font::Publisher => self.publisher.unwrap_or("Literata"),
        }
    }

    /// The width of the window less the side panel.
    fn room(&self) -> f32 {
        self.window.get().0 - if self.panel.is_some() { SIDE } else { 0.0 }
    }

    /// The width that the Bible takes from the book: nothing while it is shut.
    pub fn bible_width(&self) -> f32 {
        if !self.bible.open {
            return 0.0;
        }
        self.bible.width.clamp(bible::NARROWEST, (self.room() - BOOK_LEAST).max(bible::NARROWEST)).round()
    }

    fn margin_in(&self, room: f32) -> f32 {
        (room * self.look.margin()).round().max(32.0)
    }

    /// The margin of the page with no Bible beside it. The line over the scroll layout keeps
    /// this margin, so that it stays in place when the Bible opens.
    pub fn still_margin(&self) -> f32 {
        self.margin_in(self.room())
    }

    pub fn spread(&self) -> Spread {
        spread_for(&self.look, self.window.get(), self.panel.is_some(), self.bible_width())
    }

    fn ty(&self) -> Type {
        type_for(&self.look, self.publisher, self.window.get(), self.panel.is_some(), self.bible_width())
    }

    /// Lays the book out again when the type or the column has changed.
    pub fn retype(&mut self) {
        let ty = self.ty();
        self.flow.borrow_mut().retype(ty, &self.book);
    }

    pub fn column(&self, chapter: usize) -> Rc<Column> {
        self.flow.borrow_mut().column(&self.book, chapter, &mut |name| self.picture_size(name))
    }

    /// A picture's width and height in pixels, read from the head of its file.
    pub fn picture_size(&self, name: &str) -> Option<(f32, f32)> {
        if let Some(known) = self.pictures.borrow().sizes.get(name) {
            return *known;
        }
        let size = self.book.images.read_dimensions(&self.book.file, name);
        self.pictures.borrow_mut().sizes.insert(name.to_string(), size);
        size
    }

    /// A picture to draw `width` points wide. It is empty at first and fills in when a worker
    /// thread has read and decoded it, so a page of pictures never holds up the text.
    pub fn picture(&self, name: &str, width: f32) -> Pixels {
        // Twice the drawn width is enough for a sharp picture on a dense display.
        let limit = (width * 2.0) as u32;
        let kept_as = format!("{name}@{limit}");
        let mut pictures = self.pictures.borrow_mut();
        if let Some(at) = pictures.shown.iter().position(|(shown, _)| *shown == kept_as) {
            let kept = pictures.shown.remove(at);
            pictures.shown.push(kept);
            return pictures.shown[pictures.shown.len() - 1].1.clone();
        }
        let pixels = Pixels::new();
        pictures.shown.push((kept_as, pixels.clone()));
        if pictures.shown.len() > PICTURES_KEPT {
            pictures.shown.remove(0);
        }
        let (images, file, name, target, waker) = (self.book.images.clone(), self.book.file.clone(), name.to_string(), pixels.clone(), self.waker.clone());
        let load = move || {
            let Some(decoded) = images.read(&file, &name).and_then(|bytes| image::load_from_memory(&bytes).ok()) else { return };
            let decoded = if decoded.width() > limit { decoded.resize(limit, u32::MAX, image::imageops::FilterType::Triangle) } else { decoded };
            let rgba = decoded.to_rgba8();
            target.set(rgba.width(), rgba.height(), rgba.into_raw());
            if let Some(waker) = waker {
                waker();
            }
        };
        // With no window to wake, as in a snapshot, the picture has to be there at once.
        if self.waker.is_some() {
            let _ = picture_worker().send(Box::new(load));
        } else {
            load();
        }
        pixels
    }

    /// Allocation-free key matching what `standing()` formats, for change detection during scroll.
    pub fn standing_key(&self) -> (usize, bool, u32, usize) {
        let through = self.through();
        if through >= 1.0 {
            return (self.place.chapter, true, 100, 0);
        }
        let words = self.chapter_words_after.get(self.place.chapter).and_then(|w| w.get(self.place.block)).copied().unwrap_or(0);
        (self.place.chapter, false, (through * 100.0).round() as u32, words / 250)
    }

    /// What the foot of the scroll layout says: how far through the book the reader is, and how
    /// long the rest of the chapter takes at 250 words a minute.
    pub fn standing(&self) -> (String, String) {
        let through = self.through();
        if through >= 1.0 {
            return ("100% of the book".into(), "the end of the book".into());
        }
        let words = self.chapter_words_after.get(self.place.chapter).and_then(|w| w.get(self.place.block)).copied().unwrap_or(0);
        let left = match words / 250 {
            0 => "less than a minute left in the chapter".to_string(),
            1 => "about 1 minute left in the chapter".to_string(),
            minutes => format!("about {minutes} minutes left in the chapter"),
        };
        (format!("{:.0}% of the book", through * 100.0), left)
    }

    /// How far through the book the reader is, from 0 to 1. A scroll counts from the top of
    /// the window, so the end of the book is where its last block shows.
    pub fn through(&self) -> f64 {
        if self.ended && !self.look.pages() { 1.0 } else { self.progress(self.place) }
    }

    /// Lays out chapters not seen yet, for a few milliseconds. Returns `(has_more, visible_changed)`.
    fn lay_more(&mut self) -> (bool, bool) {
        let began = std::time::Instant::now();
        let watch_toc = self.panel == Some(Panel::Contents);
        let pages_mode = self.look.pages();
        let cur_chapter = self.place.chapter;
        let mut visible_changed = false;
        let mut laid_any = false;
        while began.elapsed().as_millis() < 6 {
            let Some(chapter) = self.flow.borrow_mut().pending() else {
                return (false, visible_changed || (laid_any && (watch_toc || pages_mode)));
            };
            self.column(chapter);
            laid_any = true;
            if watch_toc || (pages_mode && chapter < cur_chapter) {
                visible_changed = true;
            }
        }
        (true, visible_changed)
    }

    /// The pages before a chapter, and the pages in the whole book.
    pub fn page_counts(&self, chapter: usize) -> (usize, usize) {
        let spread = self.spread();
        self.flow.borrow_mut().page_counts(chapter, spread.column, spread.height, self.look.size)
    }

    /// The page of the current chapter that holds a place, counted from 0. In a spread of two
    /// it is the left one.
    pub fn local_page(&self, place: Place) -> usize {
        let spread = self.spread();
        let page = self.column(place.chapter).page_of(place.block, place.offset, self.look.line(), spread.height);
        page - page % spread.pages
    }

    /// The page number of a place, counted from 1 through the whole book.
    pub fn page_number(&self, place: Place) -> usize {
        let spread = self.spread();
        let local = self.column(place.chapter).page_of(place.block, place.offset, self.look.line(), spread.height);
        self.page_counts(place.chapter).0 + local + 1
    }

    /// Turns the page forward or back. Past a chapter's end is the next chapter's start.
    pub fn turn(&mut self, forward: bool) {
        if self.book.chapters.is_empty() {
            return;
        }
        let spread = self.spread();
        let line = self.look.line();
        let start_chapter = self.place.chapter;
        let start_page = self.local_page(self.place);
        let last = self.column(start_chapter).pages(spread.height) - 1;
        let (chapter, page) = match (forward, start_page) {
            (true, page) if page + spread.pages <= last => (start_chapter, page + spread.pages),
            (true, _) if start_chapter + 1 < self.book.chapters.len() => (start_chapter + 1, 0),
            (false, page) if page >= spread.pages => (start_chapter, page - spread.pages),
            (false, _) if start_chapter > 0 => {
                let last = self.column(start_chapter - 1).pages(spread.height) - 1;
                (start_chapter - 1, last - last % spread.pages)
            }
            _ => return,
        };
        let col = self.column(chapter);
        let (block, offset) = col.at(page as f32 * spread.height, line);
        let mut next = Place { chapter, block, offset };
        if forward && chapter == start_chapter && self.local_page(next) <= start_page {
            if block + 1 < col.blocks.len() {
                next = Place { chapter, block: block + 1, offset: 0 };
            } else if chapter + 1 < self.book.chapters.len() {
                next = Place { chapter: chapter + 1, block: 0, offset: 0 };
            } else {
                return;
            }
        } else if !forward && chapter == start_chapter && self.local_page(next) >= start_page {
            next = if block > 0 {
                Place { chapter, block: block - 1, offset: col.blocks[block - 1].last_line_start() }
            } else {
                Place { chapter, block: 0, offset: 0 }
            };
        }
        self.place = next;
        self.picked = None;
        self.marked = None;
    }

    pub fn go(&mut self, place: Place) {
        self.place = self.clamp_place(place);
        self.jump = Some(self.place);
        self.picked = None;
        self.marked = None;
    }

    /// How far under the top of the scroll a block of the open chapter is, as near as the
    /// layout tells: the first block on screen can be part of the way off it.
    pub fn depth_of(&self, place: Place) -> f32 {
        let height = self.window.get().1 - BAR_HEIGHT;
        if place.chapter != self.place.chapter {
            return (height * 0.4).round();
        }
        let column = self.column(place.chapter);
        let under = column.tops.get(place.block).zip(column.tops.get(self.place.block)).map_or(0.0, |(at, top)| at - top);
        under.clamp(SCROLL_TOP, (height * 0.6).round())
    }

    /// The row of the scroll layout that holds a block.
    pub fn row_of(&self, chapter: usize, block: usize) -> usize {
        self.starts.get(chapter).copied().unwrap_or(0) + block
    }

    pub fn block_of(&self, row: usize) -> (usize, usize) {
        let chapter = self.starts.partition_point(|start| *start <= row).saturating_sub(1);
        (chapter, row - self.starts.get(chapter).copied().unwrap_or(0))
    }

    pub fn rows(&self) -> usize {
        self.total_rows
    }

    /// The highlights belonging to `chapter`, in place order.
    pub fn chapter_highlights(&self, chapter: usize) -> &[Highlight] {
        let start = self.highlights.partition_point(|h| h.start.chapter < chapter);
        let len = self.highlights[start..].partition_point(|h| h.start.chapter == chapter);
        &self.highlights[start..start + len]
    }

    /// The contents entry the place falls under.
    pub fn toc_at(&self, place: Place) -> Option<usize> {
        let target = (place.chapter, place.block);
        if self.toc_sorted {
            self.book.toc.partition_point(|t| (t.chapter, t.block) <= target).checked_sub(1)
        } else {
            self.book.toc.iter().rposition(|t| (t.chapter, t.block) <= target)
        }
    }

    /// "Chapter 1, Loomings": where a place is, as the library and the highlights say it.
    pub fn label_at(&self, place: Place) -> String {
        self.toc_at(place).and_then(|i| self.toc_labels.get(i)).cloned().unwrap_or_default()
    }

    /// How far through the book a place is, from 0 to 1, by its text.
    fn progress(&self, place: Place) -> f64 {
        let total = *self.chapter_byte_prefix.last().unwrap_or(&0);
        if total == 0 {
            return 0.0;
        }
        let before = self.chapter_byte_prefix.get(place.chapter).copied().unwrap_or(total);
        let inside = self.block_byte_prefix.get(place.chapter).and_then(|b| b.get(place.block).or_else(|| b.last())).copied().unwrap_or(0) + place.offset;
        ((before + inside) as f64 / total as f64).min(1.0)
    }

    /// What the library shows for the book: the chapter, the page, the time left and a line of the text.
    pub fn reading(&self) -> (f64, Reading) {
        let progress = self.through();
        let spread = self.spread();
        let (before, pages) = self.page_counts(self.place.chapter);
        let col = self.column(self.place.chapter);
        let raw_page = col.page_of(self.place.block, self.place.offset, self.look.line(), spread.height);
        let local = raw_page - raw_page % spread.pages;
        let excerpt = self.book.chapters.get(self.place.chapter).and_then(|chapter| {
            let block = chapter.blocks.iter().skip(self.place.block).find(|b| b.kind == Kind::Para || b.kind == Kind::Quote)?;
            let mut from = if self.place.block < chapter.blocks.len() && std::ptr::eq(block, &chapter.blocks[self.place.block]) { self.place.offset.min(block.text.len()) } else { 0 };
            while !block.text.is_char_boundary(from) {
                from += 1;
            }
            let rest = &block.text[from..];
            let truncated = rest.chars().nth(170).is_some();
            let line: String = rest.chars().take(170).collect();
            let line = if truncated && let Some((head, _)) = line.rsplit_once(' ') { head.to_string() } else { line };
            Some(if from > 0 { format!("…{line}") } else { line })
        });
        let words = (self.words as f64 * (1.0 - progress)) as u32;
        let reading = Reading { label: self.label_at(self.place), excerpt: excerpt.unwrap_or_default(), page: (before + raw_page + 1) as u32, pages: pages as u32, minutes_left: words / 250 };
        // The last page of the last chapter is the end of the book.
        let last = self.place.chapter + 1 == self.book.chapters.len() && local + spread.pages >= col.pages(spread.height);
        (if last && self.look.pages() { 1.0 } else { progress }, reading)
    }

    pub fn save(&self, lib: &Library, now: i64) {
        let (progress, reading) = self.reading();
        let (then, _) = self.moved.get();
        let will_log = (1..=300).contains(&(now - then));
        if will_log {
            let _ = lib.db.transaction(|db| {
                db.save_place(self.row.id, self.place, progress, &reading, now)?;
                self.log_into(db, progress, now);
                Ok(())
            });
        } else {
            self.moved.set((now, progress));
            let _ = lib.db.save_place(self.row.id, self.place, progress, &reading, now);
        }
    }

    /// Adds the time since the reader last moved through the book, and the words passed in
    /// it, to the day's reading. A long pause is not reading, and a jump is not words read.
    pub fn log(&self, lib: &Library, progress: f64, now: i64) {
        self.log_into(&lib.db, progress, now);
    }

    fn log_into(&self, db: &db::Db, progress: f64, now: i64) {
        const IDLE: i64 = 300;
        const FASTEST_WORDS_A_SECOND: f64 = 15.0;
        let (then, from) = self.moved.replace((now, progress));
        let seconds = now - then;
        if (1..=IDLE).contains(&seconds) {
            let words = ((progress - from).max(0.0) * self.words as f64).min(seconds as f64 * FASTEST_WORDS_A_SECOND) as i64;
            let _ = db.add_reading(Read { book: self.row.id, day: db::day_of(now), seconds, words });
        }
    }

    pub fn save_look(&self, lib: &Library) {
        if let Ok(json) = serde_json::to_string(&self.look) {
            let _ = lib.db.set_setting("look", &json);
        }
    }

    /// Reads a selection off the page as places in the book.
    pub fn pick(&self, selection: &TextSelection) -> Option<Picked> {
        let ends = selection.texts().iter().filter(|t| t.is_selected()).filter_map(|t| {
            let (chapter, block) = view::block_in(t.path())?;
            let column = self.flow.borrow().laid(chapter)?;
            let laid = column.blocks.get(block)?;
            let src_block = self.book.chapters.get(chapter)?.blocks.get(block)?;
            let composed = laid.composed(src_block);
            Some((Place { chapter, block, offset: composed.source_at(t.range().start) }, Place { chapter, block, offset: composed.source_at(t.range().end) }))
        });
        let ends: Vec<(Place, Place)> = ends.collect();
        let (start, end) = (ends.first()?.0, ends.last()?.1);
        let text = self.text_between(start, end);
        (start.chapter == end.chapter && !text.trim().is_empty()).then_some(Picked { start, end, text })
    }

    /// The book's own words between two places in one chapter.
    pub fn text_between(&self, start: Place, end: Place) -> String {
        let Some(chapter) = self.book.chapters.get(start.chapter) else { return String::new() };
        let blocks = &chapter.blocks;
        if blocks.is_empty() {
            return String::new();
        }
        let mut out = Vec::new();
        for block in start.block..=end.block.min(blocks.len().saturating_sub(1)) {
            let text = &blocks[block].text;
            let from = if block == start.block { start.offset.min(text.len()) } else { 0 };
            let to = if block == end.block { end.offset.min(text.len()) } else { text.len() };
            if from < to && text.is_char_boundary(from) && text.is_char_boundary(to) {
                out.push(text[from..to].replace('\n', " "));
            }
        }
        out.join("\n")
    }

    /// Marks the selected text. Nothing is asked; ⌘Z takes it back.
    pub fn highlight(&mut self, lib: &Library, now: i64) -> Option<i64> {
        let picked = self.picked.take()?;
        let (tint, stroke) = self.pen;
        let mark = Highlight { id: 0, book: self.row.id, start: picked.start, end: picked.end, text: picked.text, note: String::new(), created: now, label: self.label_at(picked.start), page: self.page_number(picked.start) as u32, tint, stroke };
        let id = lib.db.add_highlight(&mark).ok()?;
        self.highlights.push(Highlight { id, ..mark });
        self.highlights.sort_by_key(|h| (h.start, h.end));
        self.undo.push(id);
        Some(id)
    }

    /// Chooses the colour and the stroke of the highlights to come, and remembers them.
    pub fn set_pen(&mut self, lib: &Library, pen: Pen) {
        self.pen = pen;
        let _ = lib.db.set_setting("pen", &format!("{},{}", pen.0 as u8, pen.1 as u8));
    }

    /// Gives a highlight that is there another colour and stroke.
    pub fn repen(&mut self, lib: &Library, id: i64, pen: Pen) {
        if lib.db.set_pen(id, pen).is_ok()
            && let Some(mark) = self.highlights.iter_mut().find(|h| h.id == id)
        {
            (mark.tint, mark.stroke) = pen;
        }
    }

    pub fn remove_highlight(&mut self, lib: &Library, id: i64) {
        if lib.db.delete_highlight(id).is_ok() {
            self.marked = None;
            self.highlights.retain(|h| h.id != id);
            self.undo.retain(|u| *u != id);
        }
    }

    pub fn undo(&mut self, lib: &Library) -> bool {
        let Some(id) = self.undo.last().copied() else { return false };
        self.remove_highlight(lib, id);
        true
    }

    pub fn save_note(&mut self, lib: &Library) {
        let Some(draft) = self.note.take() else { return };
        let note = draft.edit.text.trim().to_string();
        if lib.db.set_note(draft.highlight, &note).is_ok()
            && let Some(h) = self.highlights.iter_mut().find(|h| h.id == draft.highlight)
        {
            h.note = note;
        }
    }

    /// Puts a bookmark on the page, or takes off the one that is there.
    pub fn toggle_bookmark(&mut self, lib: &Library, now: i64) {
        if let Some(id) = self.bookmark_here() {
            if lib.db.delete_bookmark(id).is_ok() {
                self.bookmarks.retain(|b| b.id != id);
            }
            return;
        }
        let (_, reading) = self.reading();
        let mark = Bookmark { id: 0, book: self.row.id, place: self.place, label: reading.label, page: reading.page, created: now };
        if let Ok(id) = lib.db.add_bookmark(&mark) {
            self.bookmarks.push(Bookmark { id, ..mark });
            self.bookmarks.sort_by_key(|b| b.place);
        }
    }

    /// The bookmark on the pages in view, if there is one.
    pub fn bookmark_here(&self) -> Option<i64> {
        let here = self.local_page(self.place);
        self.bookmarks.iter().find(|b| b.place.chapter == self.place.chapter && self.local_page(b.place) == here).map(|b| b.id)
    }

    /// Finds the words in the search field through the whole book.
    pub fn search(&mut self) {
        let needle = self.find.text.trim().to_lowercase();
        self.found.clear();
        if needle.len() < 2 {
            return;
        }
        let mut found = Vec::new();
        let ascii = needle.is_ascii();
        let needle_bytes = needle.as_bytes();
        let nlen = needle_bytes.len();
        let has_i = ascii && needle_bytes.contains(&b'i');
        let has_k = ascii && needle_bytes.contains(&b'k');
        let probe = if ascii { None } else { needle_bytes.iter().copied().find(|&b| b < 0x80 && b != b'i' && b != b'k') };
        'chapters: for (chapter, c) in self.book.chapters.iter().enumerate() {
            for (block, b) in c.blocks.iter().enumerate() {
                let hay = b.text.as_bytes();
                if hay.len() < nlen && ascii && !has_i {
                    continue;
                }
                let mut push_hit = |offset: usize| -> bool {
                    if !b.text.is_char_boundary(offset) {
                        return false;
                    }
                    let mut from = offset.saturating_sub(40);
                    while !b.text.is_char_boundary(from) {
                        from -= 1;
                    }
                    let rest = &b.text[from..];
                    let end = if rest.len() <= 110 {
                        rest.len()
                    } else {
                        rest.char_indices().nth(110).map_or(rest.len(), |(i, _)| i)
                    };
                    let slice = &rest[..end];
                    let snippet = if find_byte(slice.as_bytes(), b'\n').is_some() {
                        slice.replace('\n', " ")
                    } else {
                        slice.to_string()
                    };
                    let place = Place { chapter, block, offset };
                    found.push(Found { place, label: self.label_at(place), snippet });
                    found.len() >= 300
                };
                if ascii && !has_special_ascii_lower(hay, has_i, has_k) {
                    let mut hits = 0usize;
                    let mut pos = 0usize;
                    while pos + nlen <= hay.len() && hits < 3 {
                        let Some(rel) = find_ascii_ci(&hay[pos..], needle_bytes) else { break };
                        let at = pos + rel;
                        if push_hit(at) {
                            break 'chapters;
                        }
                        hits += 1;
                        pos = at + nlen;
                    }
                } else {
                    if !ascii {
                        if b.text.is_ascii() {
                            continue;
                        }
                        if let Some(p) = probe
                            && find_byte2(hay, p, p.to_ascii_uppercase()).is_none()
                        {
                            continue;
                        }
                    }
                    let lower = b.text.to_lowercase();
                    // A lowered text can differ in length, so only offsets that are still boundaries are used.
                    for (offset, _) in lower.match_indices(&needle).take(3) {
                        if push_hit(offset) {
                            break 'chapters;
                        }
                    }
                }
            }
        }
        self.found = found;
    }

    /// Any key, click or scroll pauses auto-scroll; Space starts it again.
    pub fn pause(&mut self) {
        self.auto = false;
    }

    pub fn show_bar(&mut self) {
        self.bar = Bar::Shown;
    }

    /// The pointer has left the top edge: the toolbar stays two more seconds.
    pub fn leave_bar(&mut self, clock: f64, tx: &mut Tx) {
        if self.bar == Bar::Shown && !self.bar_held() {
            self.bar = Bar::Leaving(clock + BAR_LINGER);
            tx.wake_after(std::time::Duration::from_secs_f64(BAR_LINGER));
        }
    }

    /// The toolbar stays while one of its panels is open.
    fn bar_held(&self) -> bool {
        self.panel.is_some() || self.appearance
    }

    pub fn bar_shown(&self) -> bool {
        self.bar != Bar::Hidden || self.bar_held()
    }

    /// Runs the reader's timers. True when something on screen changed.
    pub fn tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let step = (clock - self.last_tick).clamp(0.0, 0.1);
        self.last_tick = clock;
        let mut changed = false;
        if let Bar::Leaving(due) = self.bar
            && clock >= due
        {
            self.bar = Bar::Hidden;
            changed = true;
        }
        let (has_more, laid_visible) = self.lay_more();
        if has_more {
            tx.wake_after(std::time::Duration::from_millis(1));
        }
        if laid_visible {
            changed = true;
        }
        if self.look.layout == Layout::Scroll || self.look.layout == Layout::AutoScroll {
            if let Some(place) = self.jump.take() {
                tx.scroll_key_to(view::block_key("", place.chapter, place.block), SCROLL_TOP);
            }
            if self.auto && self.look.layout == Layout::AutoScroll {
                self.scroll.set(self.scroll.get() + AUTO_SPEED * step as f32);
                tx.scroll_to_instant("page", 0.0, self.scroll.get());
                tx.wake_after(std::time::Duration::from_millis(8));
            }
        }
        changed
    }
}

/// Points a second: a line of 18-point type every two seconds.
const AUTO_SPEED: f32 = 14.0;

fn spread_for(look: &Look, (width, height): (f32, f32), has_panel: bool, bible_width: f32) -> Spread {
    let room = width - if has_panel { SIDE } else { 0.0 } - bible_width;
    let line = look.line();
    let lines = ((height - HEAD - BODY_TOP - FOOT) / line).floor().max(4.0);
    let margin = (room * look.margin()).round().max(32.0);
    // Two pages side by side need room for two columns a person can read.
    let two = look.pages() && (room - 2.0 * margin - PAGE_GAP) / 2.0 >= 380.0;
    let (pages, gap) = if two { (2, PAGE_GAP) } else { (1, 0.0) };
    let column = ((room - 2.0 * margin - gap) / pages as f32).floor().max(200.0);
    Spread { pages, margin, gap, column, height: lines * line }
}

fn type_for(look: &Look, publisher: Option<&'static str>, window: (f32, f32), has_panel: bool, bible_width: f32) -> Type {
    let spread = spread_for(look, window, has_panel, bible_width);
    let family = match look.font {
        Font::Literata => "Literata",
        Font::Newsreader => "Newsreader",
        Font::Inter => "Inter",
        Font::Publisher => publisher.unwrap_or("Literata"),
    };
    let (page, tallest) = if look.pages() { (spread.height, spread.height) } else { (0.0, (window.1 - BAR_HEIGHT - 2.0 * look.line()).max(200.0)) };
    Type { family, size: look.size, line: look.line(), column: spread.column, justify: look.justify, page, tallest }
}

pub fn parse_key(key: &str) -> Option<(usize, usize)> {
    let (chapter, block) = key.rsplit_once('b')?.1.split_once('-')?;
    Some((chapter.parse().ok()?, block.parse().ok()?))
}

/// Splits "Chapter 12: Biographical" or "XII. Biographical" into the number and the name.
pub fn numbered(title: &str) -> (Option<u32>, String) {
    let lower = title.to_lowercase();
    let rest = lower.strip_prefix("chapter ").map_or(title, |_| &title[8..]);
    let end = rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len());
    let (head, tail) = rest.split_at(end);
    let number = head.parse::<u32>().ok().or_else(|| roman(head));
    let named = lower.starts_with("chapter ") || tail.trim_start().starts_with(['.', ':', '—', '–']) || (tail.is_empty() && head.parse::<u32>().is_ok());
    match number {
        Some(n) if named => (Some(n), tail.trim_start_matches(|c: char| !c.is_alphanumeric()).to_string()),
        _ => (None, title.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chapter_titles_split_into_number_and_name() {
        assert_eq!(numbered("Chapter 12: Biographical"), (Some(12), "Biographical".into()));
        assert_eq!(numbered("XII. Biographical"), (Some(12), "Biographical".into()));
        assert_eq!(numbered("Chapter 7"), (Some(7), String::new()));
        assert_eq!(numbered("Loomings"), (None, "Loomings".into()));
        assert_eq!(numbered("I Have a Dream"), (None, "I Have a Dream".into()));
        assert_eq!(numbered("Etymology"), (None, "Etymology".into()));
    }

    #[test]
    fn keys_name_a_chapter_and_a_block() {
        assert_eq!(parse_key("b3-17"), Some((3, 17)));
        assert_eq!(parse_key("right-b0-2"), Some((0, 2)));
        assert_eq!(parse_key("toolbar"), None);
    }

    #[test]
    fn reader_indexes_progress_highlights_and_search() {
        let dir = std::env::temp_dir().join(format!("ribbon-reader-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::open(&dir).unwrap();
        let block = |text: &str| crate::book::html::Block { text: text.into(), ..crate::book::html::Block::default() };
        let chapters: Vec<_> = (0..4)
            .map(|c| crate::book::Chapter { title: format!("Chapter {c}"), blocks: (0..100).map(|i| block(&format!("Whale chapter {c} line {i} whale"))).collect() })
            .collect();
        let book = Book { chapters, ..Book::default() };
        let id = lib.db.add_book("whale.epub", "epub", &book.meta, (1000, book.words()), None, 1_000_000).unwrap();
        let _ = lib.db.add_highlight(&Highlight { book: id, start: Place { chapter: 2, block: 5, offset: 0 }, end: Place { chapter: 2, block: 5, offset: 5 }, ..Highlight::default() });
        let _ = lib.db.add_highlight(&Highlight { book: id, start: Place { chapter: 0, block: 1, offset: 0 }, end: Place { chapter: 0, block: 1, offset: 5 }, ..Highlight::default() });
        let row = lib.db.books().unwrap().remove(0);

        let mut r = Reader::new(&lib, row, book, Place::default(), None);
        assert_eq!(r.rows(), 400);
        assert_eq!(r.chapter_highlights(0).len(), 1);
        assert_eq!(r.chapter_highlights(1).len(), 0);
        assert_eq!(r.chapter_highlights(2).len(), 1);
        assert_eq!(r.progress(r.place), 0.0);
        r.place = Place { chapter: 2, block: 0, offset: 0 };
        assert!((r.progress(r.place) - 0.5).abs() < 0.05);

        r.find = TextEdit::new("WHALE");
        r.search();
        assert_eq!(r.found.len(), 300);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paged_turn_always_advances_and_handles_empty_books_and_bounds() {
        let dir = std::env::temp_dir().join(format!("ribbon-reader-inv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::open(&dir).unwrap();
        lib.db.set_setting("look", &serde_json::to_string(&Look { size: 0.0, ..Look::default() }).unwrap()).unwrap();
        lib.db.add_book("empty.epub", "epub", &crate::book::Meta::default(), (10, 0), None, 1000).unwrap();
        let row = lib.db.books().unwrap().remove(0);

        // Empty book and empty chapter do not panic, and clamped look.size stays inside SIZES.
        let mut empty = Reader::new(&lib, row.clone(), Book { chapters: vec![crate::book::Chapter::default()], ..Book::default() }, Place::default(), None);
        assert!(empty.look.size >= SIZES.0);
        assert_eq!(empty.reading().0, 0.0);
        assert_eq!(empty.text_between(Place::default(), Place::default()), "");
        empty.turn(true);

        // Unindented paragraph ending at page bottom advances past its trailing space.
        let book = Book {
            chapters: vec![
                crate::book::Chapter {
                    title: "Ch1".into(),
                    blocks: vec![
                        crate::book::html::Block { kind: Kind::Para, text: "Call me Ishmael.".into(), paragraph: true, ..Default::default() },
                        crate::book::html::Block { kind: Kind::Para, text: "Second paragraph on page two.".into(), paragraph: true, ..Default::default() },
                    ],
                },
                crate::book::Chapter {
                    title: "Ch2".into(),
                    blocks: vec![crate::book::html::Block { kind: Kind::Para, text: "caption ".repeat(120).trim().to_string(), small: true, ..Default::default() }],
                },
            ],
            indented: false,
            ..Book::default()
        };
        let mut r = Reader::new(&lib, row, book, Place::default(), None);
        assert_eq!(r.reading().1.excerpt, "Call me Ishmael.");
        r.go(Place { chapter: 0, block: 99, offset: 999 });
        assert_eq!(r.place.block, 1);

        r.go(Place::default());
        r.look.size = 18.0;
        r.look.layout = Layout::Pages;
        r.window.set((500.0, 200.0));
        r.retype();
        let mut words = 5;
        loop {
            r.book.chapters[0].blocks[0].text = "hello ".repeat(words).trim().to_string();
            let ty = r.flow.borrow().ty;
            r.flow = RefCell::new(Flow::new(ty, &r.book));
            if r.column(0).blocks[0].line_count() == 4 {
                break;
            }
            words += 1;
            assert!(words < 200);
        }
        assert_eq!(r.local_page(r.place), 0);
        r.turn(true);
        assert!(r.local_page(r.place) > 0, "unindented paragraph deadlocked turn(true)");

        // Multi-page small caption advances cleanly.
        r.window.set((500.0, 480.0));
        r.retype();
        r.go(Place { chapter: 1, block: 0, offset: 0 });
        assert!(r.column(1).pages(r.spread().height) >= 2);
        assert_eq!(r.local_page(r.place), 0);
        r.turn(true);
        assert!(r.local_page(r.place) > 0, "small caption block deadlocked turn(true)");
        r.turn(false);
        assert_eq!(r.local_page(r.place), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
