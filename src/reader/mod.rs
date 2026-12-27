pub mod flow;
pub mod lines;
pub mod view;

use crate::bible::{self, Bible};
use crate::book::{Block, Book, Kind, TocEntry, roman};
use crate::hash::{FastHasher, FastMap};
use crate::library::Library;
use crate::library::db::{self, BookRow, Bookmark, Highlight, Pen, Place, Read, Reading, Stroke, Tint};
use crate::library::search::{fold, fold_char, fold_with, is_accent};
use crate::library::text::clip_to;
use crate::theme::Palette;
use flow::{Column, Flow, Type};
use lines::{Face, faces};
use rune::{Pixels, SelectionChange, TextEdit, TextMark, TextSelection, Tx, Waker};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering::{Equal, Greater, Less};
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc::Sender};
use std::time::{Duration, Instant};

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

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub paper: Paper,
    pub font: Font,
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

    pub fn line(&self) -> f32 {
        let ratio = match self.spacing {
            Step::Less => 1.42,
            Step::Normal => 29.0 / 18.0,
            Step::More => 1.85,
        };
        (self.size * ratio).round()
    }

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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Bar {
    Hidden,
    Shown,
    Leaving(f64),
}

pub const BAR_HEIGHT: f32 = 52.0;
const BAR_LINGER: f64 = 2.0;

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
    /// Where a press goes: to `place`, or to the quotation that stands before it.
    pub opens: Place,
    /// The found words in the block.
    pub words: Vec<Range<usize>>,
    pub label: String,
    pub snippet: String,
    pub marks: Vec<Range<usize>>,
}

/// What Cmd-Z takes back.
pub enum Undo {
    Highlights(Vec<i64>),
    /// The marks of the Bible before the change.
    Verses(BTreeMap<(usize, u16, u16), Pen>),
}

/// The place that a jump left, and the place where it landed.
#[derive(Clone, Copy)]
pub struct Back {
    pub from: Place,
    to: Place,
}

/// The found words in the block of the place that the user opened last.
pub struct Sought {
    pub place: Place,
    pub words: Vec<Range<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spread {
    pub pages: usize,
    pub margin: f32,
    pub gap: f32,
    pub column: f32,
    pub height: f32,
}

/// A selection that goes from one page of a spread to the other. For two texts side by side Rune can only find the
/// upper one of each page, so during such a drag the page without the pointer hides its text and shows a copy.
#[derive(Clone, Default, PartialEq)]
pub struct Reach {
    /// The words of the two pages are one text.
    pub both: bool,
    /// The page where the drag began, if a drag selects words at this time.
    from: Option<&'static str>,
    /// The pointer is on the right page.
    right: bool,
    /// The selected words of the copy.
    pub marks: Vec<TextMark>,
}

impl Reach {
    /// The page that shows a copy.
    pub fn copied(&self) -> Option<&'static str> {
        (self.both && self.from.is_some()).then_some(if self.right { "left-" } else { "right-" })
    }

    /// Takes in the page under the pointer. Tells if a page must change.
    pub fn over(&mut self, right: bool) -> bool {
        let before = self.copied();
        self.right = right;
        self.join();
        self.copied() != before
    }

    /// Takes in a change of the selection. Tells if a page must change.
    pub fn follow(&mut self, change: &SelectionChange) -> bool {
        let before = self.clone();
        let Some(selection) = change.selection() else {
            *self = Reach { right: self.right, ..Reach::default() };
            return *self != before;
        };
        let on = |text: &rune::SelectedText, page: &str| text.path().contains(&format!("/lines/{page}"));
        let began = || if selection.texts().iter().any(|text| on(text, "right-")) { "right-" } else { "left-" };
        self.from = change.dragging().then(|| self.from.unwrap_or_else(began));
        self.join();
        self.marks.clear();
        if let Some(page) = self.copied() {
            let texts = selection.texts().iter().filter(|text| on(text, page));
            self.marks.extend(texts.filter_map(|text| {
                let (leaf, inside) = text.path().split_once("/lines/")?;
                Some(TextMark::new(format!("{leaf}/copy/{}", inside.replace(page, "copy-")), text.range(), text.mark().text()))
            }));
        }
        *self != before
    }

    fn join(&mut self) {
        self.both |= self.from.is_some_and(|from| (from == "right-") != self.right);
    }
}

pub const HEAD: f32 = 72.0;
pub const BODY_TOP: f32 = 40.0;
pub const FOOT: f32 = 90.0;
pub const PAGE_GAP: f32 = 96.0;
pub const SIDE: f32 = 320.0;
const BOOK_LEAST: f32 = 360.0;
const READABLE_COLUMN: f32 = 380.0;
pub const SCROLL_TOP: f32 = 60.0;
pub const WORDS_A_MINUTE: u32 = 250;
const SAVE_EVERY: i64 = 60;

pub struct Reader {
    pub row: BookRow,
    pub book: Rc<Book>,
    pub look: Look,
    pub flow: Rc<RefCell<Flow>>,
    pub place: Place,
    pub bar: Bar,
    pub panel: Option<Panel>,
    /// The first row that shows in each list of the side panel.
    pub tops: [usize; 4],
    pub appearance: bool,
    pub bible: Bible,
    pub highlights: Vec<Highlight>,
    pub pen: Pen,
    pub bookmarks: Vec<Bookmark>,
    pub picked: Option<Picked>,
    pub note: Option<NoteDraft>,
    pub marked: Option<i64>,
    pub ended: bool,
    pub zoomed: Option<String>,
    pub zen: Cell<bool>,
    /// The window was in full screen in the last run of the view.
    full: Cell<bool>,
    pub undo: Vec<Undo>,
    pub find: TextEdit,
    pub found: Vec<Found>,
    /// The number of places in the book. `found` has the first of them.
    pub places: usize,
    /// The words that `found` answers.
    pub asked: String,
    /// The words of the library search that opened the book.
    pub library_words: String,
    pub sought: Option<Sought>,
    pub auto: bool,
    pub swipe: f32,
    /// A gesture of the trackpad runs. A mouse wheel sends no start and no end.
    gesture: bool,
    /// The fingers turned the page, so the momentum after them must not turn it again.
    flicked: bool,
    pub reach: Reach,
    pub window: Cell<(f32, f32)>,
    pub scroll: Rc<Cell<f32>>,
    pub scroll_end: Rc<Cell<f32>>,
    pub jump: Option<Place>,
    pub back: Option<Back>,
    pub starts: Vec<usize>,
    total_rows: usize,
    chapter_byte_prefix: Vec<usize>,
    block_byte_prefix: Vec<Vec<usize>>,
    chapter_words_after: Vec<Vec<usize>>,
    pub toc_parsed: Vec<(Option<u32>, String)>,
    pub toc_has_numbers: bool,
    toc_labels: Vec<String>,
    toc_sorted: bool,
    publisher: Option<&'static str>,
    words: usize,
    moved: Cell<Moved>,
    /// The row after the last one on the screen.
    bottom: usize,
    saved: Cell<i64>,
    last_tick: f64,
    last_end: f32,
    pictures: RefCell<Pictures>,
    waker: Option<Waker>,
}

/// The last record of the reading time.
#[derive(Clone, Copy)]
struct Moved {
    time: i64,
    progress: f64,
    /// Words that the user had the time to read and that are still on the screen. One scroll moves them away
    /// in many small steps, and only the first step has the time.
    spare: f64,
}

#[derive(Default)]
struct Pictures {
    sizes: FastMap<String, Option<(f32, f32)>>,
    shown: Vec<Shown>,
    round: u64,
    landed: Arc<AtomicBool>,
    /// The time of the last new layout.
    laid: Option<Instant>,
}

struct Shown {
    name: String,
    limit: u32,
    /// The last run of the view that drew the picture.
    round: u64,
    load: Arc<Load>,
}

#[derive(Default)]
struct Load {
    pixels: Pixels,
    failed: AtomicBool,
}

impl Load {
    fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    fn shows(&self) -> bool {
        self.pixels.size().0 > 0
    }
}

const PICTURES_KEPT: usize = 16;
/// How long a new width waits for the next one while the old pixels show, so that a drag of the window edge decodes only when it stops.
const PICTURE_REST: Duration = Duration::from_millis(200);
/// The same for the rest of a long chapter. The frames of a drag come closer together than this.
const CHAPTER_REST: Duration = Duration::from_millis(50);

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

/// Registers each font of the book, and names the family that is most like the one of its body text:
/// it has a regular face, and the most faces.
fn publisher_family(fonts: &[Vec<u8>]) -> Option<&'static str> {
    let mut families: Vec<(&'static str, bool, usize)> = Vec::new();
    for font in fonts {
        let Some(name) = register_publisher_font(font) else { continue };
        match families.iter_mut().find(|family| family.0 == name) {
            Some(family) => (family.1, family.2) = (family.1 || is_regular(font), family.2 + 1),
            None => families.push((name, is_regular(font), 1)),
        }
    }
    families.into_iter().rev().max_by_key(|family| (family.1, family.2)).map(|family| family.0)
}

/// Reads the weight and the italic bit in the OS/2 table of a font file.
fn is_regular(font: &[u8]) -> bool {
    let number = |at: usize| Some(u16::from_be_bytes(font.get(at..at + 2)?.try_into().ok()?));
    let regular = || {
        let entry = (0..usize::from(number(4)?)).map(|i| 12 + 16 * i).find(|&at| font.get(at..at + 4) == Some(b"OS/2"))?;
        let table = usize::from(number(entry + 8)?) << 16 | usize::from(number(entry + 10)?);
        Some((300..=500).contains(&number(table + 4)?) && number(table + 62)? & 1 == 0)
    };
    regular().unwrap_or(false)
}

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
        let publisher = publisher_family(&book.fonts);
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
                b_words.push(b.words());
            }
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
        let toc_parsed: Vec<(Option<u32>, String)> = numbered_toc(&book.toc);
        let toc_has_numbers = toc_parsed.iter().any(|(n, name)| n.is_some() && !name.is_empty());
        let toc_labels: Vec<String> = toc_parsed.iter().map(label).collect();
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
            moved: Cell::new(Moved { time: crate::state::now(), progress: 0.0, spare: 0.0 }),
            bottom: 0,
            saved: Cell::new(crate::state::now()),
            bookmarks: lib.db.bookmarks(row.id).unwrap_or_default(),
            bible,
            flow: Rc::new(RefCell::new(Flow::with_chapter_bytes(init_ty, &book, chapter_bytes))),
            row,
            book: Rc::new(book),
            look,
            place,
            bar: Bar::Hidden,
            panel: None,
            tops: [0; 4],
            appearance: false,
            picked: None,
            note: None,
            marked: None,
            ended: false,
            zoomed: None,
            zen: Cell::new(false),
            full: Cell::new(false),
            undo: Vec::new(),
            find: TextEdit::new(""),
            sought: None,
            found: Vec::new(),
            places: 0,
            asked: String::new(),
            library_words: String::new(),
            auto: false,
            swipe: 0.0,
            gesture: false,
            flicked: false,
            reach: Reach::default(),
            window: Cell::new(init_window),
            scroll: Rc::new(Cell::new(0.0)),
            scroll_end: Rc::new(Cell::new(f32::INFINITY)),
            jump: Some(place),
            back: None,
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
            last_end: f32::INFINITY,
            pictures: RefCell::default(),
            waker,
        };
        reader.place = reader.clamp_place(reader.place);
        reader.jump = Some(reader.place);
        // The last page is saved as 100%, not as the start of that page.
        reader.moved.get_mut().progress = if reader.place == reader.row.place { reader.row.progress } else { reader.progress(reader.place) };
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

    fn room(&self) -> f32 {
        self.window.get().0 - if self.panel.is_some() { SIDE } else { 0.0 }
    }

    pub fn bible_width(&self) -> f32 {
        if !self.bible.open {
            return 0.0;
        }
        self.bible.width.clamp(bible::NARROWEST, (self.room() - BOOK_LEAST).max(bible::NARROWEST)).round()
    }

    /// A narrow window has room for the side panel or the Bible beside the book, not for both.
    pub fn narrow(&self) -> bool {
        self.window.get().0 < SIDE + bible::NARROWEST + BOOK_LEAST
    }

    pub fn show_panel(&mut self, panel: Option<Panel>) {
        self.panel = panel;
        if panel.is_some() && self.bible.open && self.narrow() {
            self.bible.close();
            self.jump = Some(self.place);
        }
        self.retype();
    }

    /// Sets the width after a drag of `dx` points from the width `from`, which can be wider than the window has room for.
    /// Only a width that shows is kept.
    pub fn drag_bible(&mut self, from: f32, dx: f32) {
        self.bible.width = from;
        let start = self.bible_width();
        self.bible.width = start - dx;
        let width = self.bible_width();
        self.bible.width = if width == start { from } else { width };
    }

    fn margin_in(&self, room: f32) -> f32 {
        (room * self.look.margin()).round().max(32.0)
    }

    pub fn still_margin(&self) -> f32 {
        self.margin_in(self.room())
    }

    pub fn spread(&self) -> Spread {
        spread_for(&self.look, self.window.get(), self.panel.is_some(), self.bible_width())
    }

    fn ty(&self) -> Type {
        type_for(&self.look, self.publisher, self.window.get(), self.panel.is_some(), self.bible_width())
    }

    pub fn retype(&mut self) {
        let ty = self.ty();
        self.flow.borrow_mut().retype(ty, &self.book);
        self.pictures.get_mut().laid = Some(Instant::now());
    }

    pub fn column(&self, chapter: usize) -> Rc<Column> {
        self.flow.borrow_mut().column(&self.book, chapter, &mut |name| self.picture_size(name))
    }

    pub fn around(&self, chapter: usize, block: usize) -> (Rc<Column>, usize) {
        self.flow.borrow_mut().around(&self.book, chapter, block, &mut |name| self.picture_size(name))
    }

    /// The column that the page numbers on the screen come from. A page number for the library needs the new one: call `column` first.
    fn last_column(&self, chapter: usize) -> Rc<Column> {
        let last = self.flow.borrow().last_column(chapter);
        last.unwrap_or_else(|| self.column(chapter))
    }

    pub fn picture_size(&self, name: &str) -> Option<(f32, f32)> {
        if let Some(known) = self.pictures.borrow().sizes.get(name) {
            return *known;
        }
        let size = self.book.images.read_dimensions(&self.book.file, name);
        self.pictures.borrow_mut().sizes.insert(name.to_string(), size);
        size
    }

    /// Starts a new run of the view. Pictures that the last run did not draw go when they are still
    /// waiting for their file, or when there are too many.
    fn next_round(&self) {
        let mut pictures = self.pictures.borrow_mut();
        let round = pictures.round;
        pictures.shown.retain(|s| s.round == round || s.load.shows() || s.load.failed());
        let mut extra = pictures.shown.len().saturating_sub(PICTURES_KEPT);
        pictures.shown.retain(|s| {
            let goes = extra > 0 && s.round != round;
            extra -= usize::from(goes);
            !goes
        });
        pictures.round += 1;
    }

    /// The picture for a width, or the same picture at an earlier width until that one is ready.
    /// `None` if the file cannot be read.
    pub fn picture(&self, name: &str, width: f32) -> Option<Pixels> {
        let source = self.picture_size(name).map_or(f32::INFINITY, |(w, _)| w);
        let limit = (width * 2.0).min(source) as u32;
        let mut pictures = self.pictures.borrow_mut();
        let round = pictures.round;
        let load = match pictures.shown.iter().position(|s| s.name == name && (s.limit == limit || s.load.failed())) {
            Some(at) => {
                let kept = pictures.shown.remove(at);
                let load = kept.load.clone();
                pictures.shown.push(Shown { round, ..kept });
                load
            }
            None => {
                let load = Arc::new(Load::default());
                let rest = pictures.laid.filter(|_| pictures.shown.iter().any(|s| s.name == name && s.load.shows())).map(|laid| laid + PICTURE_REST);
                pictures.shown.push(Shown { name: name.to_string(), limit, round, load: load.clone() });
                self.read_picture(name, limit, &load, pictures.landed.clone(), rest.unwrap_or_else(Instant::now));
                load
            }
        };
        if load.failed() {
            return None;
        }
        if !load.shows()
            && let Some(earlier) = pictures.shown.iter_mut().rev().find(|s| s.name == name && s.load.shows())
        {
            earlier.round = round;
            return Some(earlier.load.pixels.clone());
        }
        Some(load.pixels.clone())
    }

    fn read_picture(&self, name: &str, limit: u32, load: &Arc<Load>, landed: Arc<AtomicBool>, due: Instant) {
        let (images, file, name, load, waker) = (self.book.images.clone(), self.book.file.clone(), name.to_string(), Arc::downgrade(load), self.waker.clone());
        let read = move || {
            let Some(load) = load.upgrade() else { return };
            match images.read(&file, &name).and_then(|bytes| image::load_from_memory(&bytes).ok()) {
                Some(decoded) => {
                    let decoded = if decoded.width() > limit { decoded.resize(limit, u32::MAX, image::imageops::FilterType::Triangle) } else { decoded };
                    let rgba = decoded.to_rgba8();
                    load.pixels.set(rgba.width(), rgba.height(), rgba.into_raw());
                }
                None => load.failed.store(true, Ordering::Relaxed),
            }
            landed.store(true, Ordering::Release);
            if let Some(waker) = waker {
                waker();
            }
        };
        if self.waker.is_some() {
            let _ = picture_worker().send(Box::new(move || {
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                read();
            }));
        } else {
            read();
        }
    }

    pub fn standing_key(&self) -> (usize, bool, u32, usize) {
        let through = self.through();
        if through >= 1.0 {
            return (self.place.chapter, true, 100, 0);
        }
        let words = self.chapter_words_after.get(self.place.chapter).and_then(|w| w.get(self.place.block)).copied().unwrap_or(0);
        (self.place.chapter, false, (through * 100.0).round() as u32, words / WORDS_A_MINUTE as usize)
    }

    pub fn standing(&self) -> (String, String) {
        let through = self.through();
        if through >= 1.0 {
            return ("100% of the book".into(), "the end of the book".into());
        }
        let words = self.chapter_words_after.get(self.place.chapter).and_then(|w| w.get(self.place.block)).copied().unwrap_or(0);
        let left = match words / WORDS_A_MINUTE as usize {
            0 => "less than a minute left in the chapter".to_string(),
            1 => "about 1 minute left in the chapter".to_string(),
            minutes => format!("about {minutes} minutes left in the chapter"),
        };
        (format!("{:.0}% of the book", through * 100.0), left)
    }

    pub fn through(&self) -> f64 {
        if self.ended && !self.look.pages() { 1.0 } else { self.progress(self.place) }
    }

    /// Lays out what is still missing, a few milliseconds at a time. Gives the wait before the next call, and if the view changed.
    fn lay_more(&mut self) -> (Option<Duration>, bool) {
        let began = std::time::Instant::now();
        let watch_pages = self.panel.is_some_and(|panel| panel != Panel::Search);
        let pages_mode = self.look.pages();
        let cur_chapter = self.place.chapter;
        let mut visible_changed = false;
        let mut laid_any = false;
        while began.elapsed().as_millis() < 6 {
            let Some(chapter) = self.flow.borrow_mut().pending() else {
                return (None, visible_changed || (laid_any && (watch_pages || pages_mode)));
            };
            let missing = self.flow.borrow().missing(&self.book, chapter).filter(|_| !pages_mode);
            if let Some(piece) = missing {
                // The reader can scroll at the same time, so a piece starts only in the first 2 ms.
                if began.elapsed().as_millis() >= 2 {
                    break;
                }
                let mut flow = self.flow.borrow_mut();
                let wait = CHAPTER_REST.saturating_sub(flow.changed.elapsed());
                if !wait.is_zero() {
                    return (Some(wait), visible_changed);
                }
                flow.piece(&self.book, chapter, piece, &mut |name| self.picture_size(name));
                continue;
            }
            let renumbers = self.bar_shown() && self.flow.borrow().last_column(chapter).is_some();
            self.column(chapter);
            laid_any = true;
            if watch_pages || renumbers || (pages_mode && chapter < cur_chapter) {
                visible_changed = true;
            }
        }
        (Some(Duration::from_millis(1)), visible_changed)
    }

    pub fn page_counts(&self, chapter: usize) -> (usize, usize) {
        let spread = self.spread();
        self.flow.borrow_mut().page_counts(chapter, spread.column, spread.height, self.look.size)
    }

    pub fn local_page(&self, place: Place) -> usize {
        let spread = self.spread();
        let page = self.last_column(place.chapter).page_of(place.block, place.offset, self.look.line(), spread.height);
        page - page % spread.pages
    }

    /// The first place on the right page.
    fn middle(&self) -> Option<Place> {
        let (spread, chapter) = (self.spread(), self.place.chapter);
        if spread.pages < 2 {
            return None;
        }
        let (column, right) = (self.column(chapter), self.local_page(self.place) + 1);
        let (block, offset) = column.at(right as f32 * spread.height, self.look.line());
        (right < column.pages(spread.height)).then_some(Place { chapter, block, offset })
    }

    pub fn page_number(&self, place: Place) -> usize {
        let spread = self.spread();
        let local = self.last_column(place.chapter).page_of(place.block, place.offset, self.look.line(), spread.height);
        self.page_counts(place.chapter).0 + local + 1
    }

    /// The page number, if the chapter of the place has a layout, new or old.
    pub fn laid_page(&self, place: Place) -> Option<usize> {
        let laid = self.flow.borrow().last_column(place.chapter).is_some();
        laid.then(|| self.page_number(place))
    }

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
        self.swipe = 0.0;
        self.picked = None;
        self.marked = None;
    }

    pub fn go(&mut self, place: Place) {
        self.place = self.clamp_place(place);
        self.jump = Some(self.place);
        self.picked = None;
        self.marked = None;
        // The words between the two places are not read.
        self.moved.set(Moved { time: self.moved.get().time, progress: self.reading().0, spare: 0.0 });
    }

    /// Goes to a place that the reader chose from a list or a link. Jumps with no reading between them keep the first place left.
    pub fn leap(&mut self, place: Place) {
        let from = self.back.filter(|back| back.to == self.place).map_or(self.place, |back| back.from);
        self.go(place);
        self.column(self.place.chapter);
        self.back = (self.page_number(from) != self.page_number(self.place)).then_some(Back { from, to: self.place });
    }

    pub fn depth_of(&self, place: Place) -> f32 {
        let height = self.window.get().1 - BAR_HEIGHT;
        if place.chapter != self.place.chapter {
            return (height * 0.4).round();
        }
        let column = self.column(place.chapter);
        let under = column.tops.get(place.block).zip(column.tops.get(self.place.block)).map_or(0.0, |(at, top)| at - top);
        under.clamp(SCROLL_TOP, (height * 0.6).round())
    }

    /// Puts the block of the place this far below the top of the view. If its line would then be out of view,
    /// the line goes near the top. `self.place` must be the place, because only its row has the mark `here`.
    pub fn scroll_to(&mut self, place: Place, depth: f32, tx: &mut Tx) {
        let line = self.look.line();
        let block = self.shown_in(place);
        let (column, at) = self.around(place.chapter, block);
        let under = self.lead(place.chapter, block) + column.blocks.get(at).map_or(0.0, |laid| laid.line_top(place.offset, line));
        let row = view::block_key("", place.chapter, block);
        if depth + under + line > self.window.get().1 - BAR_HEIGHT {
            tx.scroll_key_to(format!("{row}/here"), SCROLL_TOP);
        } else {
            tx.scroll_key_to(row, depth);
        }
        // `scroll` is not new yet, so the auto-scroll waits.
        self.last_end = f32::NAN;
    }

    /// The block that shows a place. A title is in the block of the label above it, and its own block is an empty one below.
    fn shown_in(&self, place: Place) -> usize {
        let (column, _) = self.around(place.chapter, place.block);
        let titled = matches!(column.blocks.as_slice(), [opening, title, ..] if matches!(opening.shape, flow::Shape::Opening { .. }) && title.shape == flow::Shape::Gap);
        if titled && place.block == 1 { 0 } else { place.block }
    }

    /// The space above the first block of a chapter in the scroll layout.
    fn lead(&self, chapter: usize, block: usize) -> f32 {
        if block == 0 && chapter > 0 && !flow::labels_next(&self.book, chapter - 1) { 3.0 * self.look.line() } else { 0.0 }
    }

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

    pub fn chapter_highlights(&self, chapter: usize) -> &[Highlight] {
        let start = self.highlights.partition_point(|h| h.start.chapter < chapter);
        let len = self.highlights[start..].partition_point(|h| h.start.chapter == chapter);
        &self.highlights[start..start + len]
    }

    pub fn toc_at(&self, place: Place) -> Option<usize> {
        let target = (place.chapter, place.block);
        if self.toc_sorted {
            self.book.toc.partition_point(|t| (t.chapter, t.block) <= target).checked_sub(1)
        } else {
            self.book.toc.iter().enumerate().filter(|(_, t)| (t.chapter, t.block) <= target).max_by_key(|(_, t)| (t.chapter, t.block)).map(|(i, _)| i)
        }
    }

    pub fn label_at(&self, place: Place) -> String {
        self.toc_at(place).and_then(|i| self.toc_labels.get(i)).cloned().unwrap_or_default()
    }

    fn progress(&self, place: Place) -> f64 {
        let total = *self.chapter_byte_prefix.last().unwrap_or(&0);
        if total == 0 {
            return 0.0;
        }
        let before = self.chapter_byte_prefix.get(place.chapter).copied().unwrap_or(total);
        let inside = self.block_byte_prefix.get(place.chapter).and_then(|b| b.get(place.block).or_else(|| b.last())).copied().unwrap_or(0) + place.offset;
        ((before + inside) as f64 / total as f64).min(1.0)
    }

    pub fn reading(&self) -> (f64, Reading) {
        let spread = self.spread();
        let col = self.column(self.place.chapter);
        let (before, pages) = self.page_counts(self.place.chapter);
        let raw_page = col.page_of(self.place.block, self.place.offset, self.look.line(), spread.height);
        let local = raw_page - raw_page % spread.pages;
        let excerpt = self.book.chapters.get(self.place.chapter).and_then(|chapter| {
            let block = chapter.blocks.iter().skip(self.place.block).find(|b| b.kind == Kind::Para || b.kind == Kind::Quote)?;
            let mut from = if self.place.block < chapter.blocks.len() && std::ptr::eq(block, &chapter.blocks[self.place.block]) { self.place.offset.min(block.text.len()) } else { 0 };
            while !block.text.is_char_boundary(from) {
                from += 1;
            }
            let from = word_start(&block.text, from);
            let rest = &block.text[from..];
            let truncated = rest.chars().nth(170).is_some();
            let line: String = rest.chars().take(170).collect();
            let line = if truncated && let Some((head, _)) = line.rsplit_once(' ') { head.to_string() } else { line };
            Some(if from > 0 { format!("…{line}") } else { line })
        });
        let last = self.look.pages() && self.place.chapter + 1 == self.book.chapters.len() && local + spread.pages >= col.pages(spread.height);
        let progress = if last { 1.0 } else { self.through() };
        let words = (self.words as f64 * (1.0 - progress)) as u32;
        let reading = Reading { label: self.label_at(self.place), excerpt: excerpt.unwrap_or_default(), page: (before + raw_page + 1) as u32, pages: pages as u32, minutes_left: words / WORDS_A_MINUTE };
        (progress, reading)
    }

    pub fn save(&self, lib: &Library, now: i64) -> rusqlite::Result<()> {
        self.saved.set(now);
        let (progress, reading) = self.reading();
        let moved = lib.db.transaction(|db| {
            db.save_place(self.row.id, self.place, progress, &reading, now)?;
            self.log(db, progress, now)
        })?;
        self.moved.set(moved);
        Ok(())
    }

    /// Logs the reading time, and also saves the place from time to time, in case the app stops without a quit.
    pub fn keep_moving(&self, lib: &Library, now: i64) -> rusqlite::Result<()> {
        if now - self.saved.get() >= SAVE_EVERY {
            return self.save(lib, now);
        }
        self.moved.set(self.log(&lib.db, self.through(), now)?);
        Ok(())
    }

    fn log(&self, db: &db::Db, progress: f64, now: i64) -> rusqlite::Result<Moved> {
        const IDLE: i64 = 300;
        const FASTEST_WORDS_A_SECOND: f64 = 15.0;
        let Moved { time, progress: from, spare } = self.moved.get();
        let seconds = if (1..=IDLE).contains(&(now - time)) { now - time } else { 0 };
        let passed = (progress - from) * self.words as f64;
        let on_screen = if !self.look.pages() {
            let (chapter, block) = self.block_of(self.bottom);
            (self.progress(Place { chapter, block, offset: 0 }) - from) * self.words as f64
        } else if passed > 0.0 {
            // A turn moves all of the page away.
            passed
        } else {
            f64::MAX
        };
        let readable = if passed < 0.0 || now - time > IDLE { 0.0 } else { (spare + seconds as f64 * FASTEST_WORDS_A_SECOND).min(on_screen).max(0.0) };
        let words = passed.clamp(0.0, readable).round();
        if seconds > 0 || words > 0.0 {
            db.add_reading(Read { book: self.row.id, day: db::day_of(now), seconds, words: words as i64 })?;
        }
        Ok(Moved { time: now, progress, spare: readable - words })
    }

    pub fn save_look(&self, lib: &Library) {
        if let Ok(json) = serde_json::to_string(&self.look) {
            let _ = lib.db.set_setting("look", &json);
        }
    }

    pub fn pick(&self, selection: &TextSelection) -> Option<Picked> {
        // The selection can go on out of the window, where a long chapter has no layout yet.
        for (chapter, block) in selection.texts().iter().filter(|t| t.is_selected()).filter_map(|t| view::block_in(t.path())) {
            self.around(chapter, block);
        }
        let middle = self.middle();
        let (start, end) = selected(&self.book, &self.flow.borrow(), middle, selection)?;
        let text = self.text_between(start, end);
        (!text.trim().is_empty()).then_some(Picked { start, end, text })
    }

    pub fn text_between(&self, start: Place, end: Place) -> String {
        slices_between(&self.book, start, end).map(|(b, range)| b.text[range].replace(['\n', '\u{a0}'], " ")).collect::<Vec<_>>().join("\n")
    }

    /// Marks the selected words, and gives the last mark. A mark is in one chapter, so words of two chapters get two.
    pub fn highlight(&mut self, lib: &Library, now: i64) -> rusqlite::Result<Option<i64>> {
        let Some(Picked { start, end, .. }) = self.picked else { return Ok(None) };
        let (tint, stroke) = self.pen;
        let mut marks: Vec<Highlight> = Vec::new();
        for chapter in start.chapter..=end.chapter {
            self.column(chapter);
            let start = start.max(Place { chapter, block: 0, offset: 0 });
            let end = end.min(self.clamp_place(Place { chapter, block: usize::MAX, offset: usize::MAX }));
            let text = self.text_between(start, end);
            if !text.trim().is_empty() {
                marks.push(Highlight { id: 0, book: self.row.id, start, end, text, note: String::new(), created: now, label: self.label_at(start), page: self.page_number(start) as u32, tint, stroke });
            }
        }
        lib.db.transaction(|db| {
            for mark in &mut marks {
                mark.id = db.add_highlight(mark)?;
            }
            Ok(())
        })?;
        self.picked = None;
        let ids: Vec<i64> = marks.iter().map(|mark| mark.id).collect();
        let last = ids.last().copied();
        self.highlights.extend(marks);
        self.highlights.sort_by_key(|h| (h.start, h.end));
        self.undo.push(Undo::Highlights(ids));
        Ok(last)
    }

    pub fn set_pen(&mut self, lib: &Library, pen: Pen) {
        self.pen = pen;
        let _ = lib.db.set_setting("pen", &format!("{},{}", pen.0 as u8, pen.1 as u8));
    }

    pub fn repen(&mut self, lib: &Library, id: i64, pen: Pen) -> rusqlite::Result<()> {
        lib.db.set_pen(id, pen)?;
        if let Some(mark) = self.highlights.iter_mut().find(|h| h.id == id) {
            (mark.tint, mark.stroke) = pen;
        }
        Ok(())
    }

    pub fn remove_highlights(&mut self, lib: &Library, ids: &[i64]) -> rusqlite::Result<()> {
        lib.db.transaction(|db| ids.iter().try_for_each(|id| db.delete_highlight(*id)))?;
        self.marked = None;
        self.highlights.retain(|h| !ids.contains(&h.id));
        self.undo.retain_mut(|undo| match undo {
            Undo::Highlights(made) => {
                made.retain(|id| !ids.contains(id));
                !made.is_empty()
            }
            Undo::Verses(_) => true,
        });
        Ok(())
    }

    pub fn mark_verses(&mut self, lib: &Library, pen: Option<Pen>) -> rusqlite::Result<()> {
        let before = self.bible.marks.clone();
        self.bible.mark(&lib.db, pen)?;
        if self.bible.marks != before {
            self.undo.push(Undo::Verses(before));
        }
        Ok(())
    }

    pub fn undo(&mut self, lib: &Library) -> rusqlite::Result<()> {
        match self.undo.last() {
            Some(Undo::Highlights(ids)) => {
                let ids = ids.clone();
                self.remove_highlights(lib, &ids)
            }
            Some(Undo::Verses(before)) => {
                self.bible.set_marks(&lib.db, before.clone())?;
                self.undo.pop();
                Ok(())
            }
            None => Ok(()),
        }
    }

    pub fn save_note(&mut self, lib: &Library) -> rusqlite::Result<()> {
        let Some(draft) = &self.note else { return Ok(()) };
        let note = draft.edit.text.trim().to_string();
        lib.db.set_note(draft.highlight, &note)?;
        if let Some(h) = self.highlights.iter_mut().find(|h| h.id == draft.highlight) {
            h.note = note;
        }
        self.note = None;
        Ok(())
    }

    pub fn remove_bookmark(&mut self, lib: &Library, id: i64) -> rusqlite::Result<()> {
        lib.db.delete_bookmark(id)?;
        self.bookmarks.retain(|b| b.id != id);
        Ok(())
    }

    pub fn toggle_bookmark(&mut self, lib: &Library, now: i64) -> rusqlite::Result<()> {
        self.column(self.place.chapter);
        if let Some(id) = self.bookmark_here() {
            return self.remove_bookmark(lib, id);
        }
        let (_, reading) = self.reading();
        let mark = Bookmark { id: 0, book: self.row.id, place: self.place, label: reading.label, page: reading.page, created: now };
        let id = lib.db.add_bookmark(&mark)?;
        self.bookmarks.push(Bookmark { id, ..mark });
        self.bookmarks.sort_by_key(|b| b.place);
        Ok(())
    }

    pub fn bookmark_here(&self) -> Option<i64> {
        let mut marks = self.bookmarks.iter().filter(|b| b.place.chapter == self.place.chapter).peekable();
        marks.peek()?;
        let here = self.local_page(self.place);
        marks.find(|b| self.local_page(b.place) == here).map(|b| b.id)
    }

    pub fn search(&mut self) {
        const LISTED: usize = 300;
        let asked = self.find.text.trim();
        let plain = fold(asked);
        // Words with an accent find only the text with that accent, and words with none find each form.
        let accents = fold_with(asked, true) != plain;
        let needle = if accents { fold_with(asked, true) } else { plain.clone() };
        let (mut found, mut places) = (Vec::new(), 0);
        for (chapter, c) in self.book.chapters.iter().enumerate().filter(|_| !plain.is_empty()) {
            for (block, b) in c.blocks.iter().enumerate().filter(|(_, b)| b.kind != Kind::Image) {
                let text = fold_with(&b.text, accents);
                // "côte" is not a part of "côté".
                for (at, _) in text.match_indices(&needle).filter(|(at, _)| !text[at + needle.len()..].starts_with(is_accent)) {
                    places += 1;
                    if places > LISTED {
                        continue;
                    }
                    let words = unfold(&b.text, accents, at..at + needle.len());
                    let place = Place { chapter, block, offset: words.start };
                    let words = vec![words];
                    let (snippet, marks) = clip_to(&b.text, &words, 40, 110);
                    found.push(Found { place, opens: place, words, label: self.label_at(place), snippet, marks });
                }
            }
        }
        self.show_found(found, places);
    }

    /// Lists the answer for the words in the search field.
    pub fn show_found(&mut self, found: Vec<Found>, places: usize) {
        let asked = self.find.text.trim().to_string();
        if asked != self.asked {
            self.sought = None;
        }
        (self.found, self.places, self.asked) = (found, places, asked);
    }

    pub fn pause(&mut self) {
        self.auto = false;
    }

    pub fn show_bar(&mut self) {
        self.bar = Bar::Shown;
    }

    pub fn leave_bar(&mut self, clock: f64, tx: &mut Tx) {
        if self.bar == Bar::Shown && !self.bar_held() {
            self.bar = Bar::Leaving(clock + BAR_LINGER);
            tx.wake_after(std::time::Duration::from_secs_f64(BAR_LINGER));
        }
    }

    fn bar_held(&self) -> bool {
        self.panel.is_some() || self.appearance
    }

    pub fn bar_shown(&self) -> bool {
        self.bar != Bar::Hidden || self.bar_held()
    }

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
        changed |= self.pictures.borrow().landed.swap(false, Ordering::Acquire);
        let (wait, laid_visible) = self.lay_more();
        if let Some(wait) = wait {
            tx.wake_after(wait);
        }
        if laid_visible {
            changed = true;
        }
        if self.look.layout == Layout::Scroll || self.look.layout == Layout::AutoScroll {
            if let Some(place) = self.jump.take() {
                self.scroll_to(place, SCROLL_TOP, tx);
            }
            // Rune measures the rows around a new place, which moves the end and the offset. A step in the same frame
            // would undo that. The app can also poll more than one time in a frame.
            let end = self.scroll_end.get();
            let still = step > 0.0 && std::mem::replace(&mut self.last_end, end) == end;
            if still && self.scroll.get() >= end {
                self.auto = false;
            }
            if self.auto && self.look.layout == Layout::AutoScroll {
                if still {
                    self.scroll.set(self.scroll.get() + AUTO_SPEED * step as f32);
                    tx.scroll_to_instant("page", 0.0, self.scroll.get());
                }
                tx.wake_after(std::time::Duration::from_millis(8));
            }
        }
        changed
    }
}

const AUTO_SPEED: f32 = 14.0;

/// The places in the book where a selection on the screen starts and ends. A block that continues on the right page
/// is there two times, so the words of each page stop at the `middle` of the spread.
pub fn selected(book: &Book, flow: &Flow, middle: Option<Place>, selection: &TextSelection) -> Option<(Place, Place)> {
    let texts = selection.texts().iter().filter(|t| t.is_selected()).filter_map(|t| Some((t, view::block_in(t.path())?)));
    let ends = texts.map(|(t, (chapter, block))| {
        let (column, at) = flow.laid_around(chapter, block)?;
        let composed = column.blocks.get(at)?.composed(book.chapters.get(chapter)?.blocks.get(block)?);
        let [start, end] = [t.range().start, t.range().end].map(|at| Place { chapter, block, offset: composed.source_at(at) });
        Some(match middle {
            Some(middle) if t.path().contains("/lines/left-") => (start, end.min(middle)),
            Some(middle) if t.path().contains("/lines/right-") => (start.max(middle), end),
            _ => (start, end),
        })
    });
    let ends = ends.collect::<Option<Vec<_>>>()?;
    Some((ends.first()?.0, ends.last()?.1))
}

/// The part of each block between two places.
pub fn slices_between(book: &Book, start: Place, end: Place) -> impl Iterator<Item = (&Block, Range<usize>)> {
    let chapters = book.chapters.iter().enumerate().take(end.chapter + 1).skip(start.chapter);
    chapters.flat_map(|(chapter, c)| c.blocks.iter().enumerate().map(move |(block, b)| ((chapter, block), b))).filter_map(move |(at, b)| {
        let from = match at.cmp(&(start.chapter, start.block)) {
            Less => return None,
            Equal => start.offset,
            Greater => 0,
        };
        let to = match at.cmp(&(end.chapter, end.block)) {
            Less => b.text.len(),
            Equal => end.offset.min(b.text.len()),
            Greater => return None,
        };
        (b.kind != Kind::Image && from < to && b.text.is_char_boundary(from) && b.text.is_char_boundary(to)).then_some((b, from..to))
    })
}

pub fn html_between(book: &Book, start: Place, end: Place) -> String {
    let mut out = String::new();
    for (block, range) in slices_between(book, start, end) {
        // Without this style, HTML drops the indents of preformatted text.
        out.push_str(if block.text.contains('\u{a0}') { "<p style=\"white-space: pre-wrap\">" } else { "<p>" });
        for (part, face) in faces(&block.text, &block.marks, 0) {
            let part = part.start.max(range.start)..part.end.min(range.end);
            if part.is_empty() {
                continue;
            }
            let words = block.text[part].replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\u{a0}', " ").replace('\n', "<br>");
            out.push_str(&match face {
                Face::Italic => format!("<em>{words}</em>"),
                Face::Bold => format!("<strong>{words}</strong>"),
                Face::BoldItalic => format!("<strong><em>{words}</em></strong>"),
                Face::Regular | Face::Caps => words,
            });
        }
        out.push_str("</p>");
    }
    out
}

fn spread_for(look: &Look, (width, height): (f32, f32), has_panel: bool, bible_width: f32) -> Spread {
    let room = width - if has_panel { SIDE } else { 0.0 } - bible_width;
    let line = look.line();
    let lines = ((height - HEAD - BODY_TOP - FOOT) / line).floor().max(4.0);
    let margin = (room * look.margin()).round().max(32.0);
    let two = look.pages() && (room - 2.0 * margin - PAGE_GAP) / 2.0 >= READABLE_COLUMN;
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
    let (page, tallest) = if look.pages() { (Some(spread.height), spread.height) } else { (None, (window.1 - BAR_HEIGHT - 2.0 * look.line()).max(200.0)) };
    Type { family, size: look.size, line: look.line(), column: spread.column, justify: look.justify, page, tallest }
}

/// The part of a text that has this range in its folded form.
fn unfold(text: &str, accents: bool, folded: Range<usize>) -> Range<usize> {
    let mut form = String::with_capacity(folded.end);
    let mut start = 0;
    for (at, c) in text.char_indices() {
        let before = form.len();
        fold_char(c, accents, &mut form);
        if form.len() == before {
            continue;
        }
        if before >= folded.end {
            return start..at;
        }
        if before <= folded.start {
            start = at;
        }
    }
    start..text.len()
}

/// The start of the word around an offset, for a page that starts with the second half of a hyphenated word.
/// Letters without a case, such as Chinese, do not move: their text has no spaces to stop at.
fn word_start(text: &str, at: usize) -> usize {
    let cased = |c: char| c.is_lowercase() || c.is_uppercase();
    if !text[at..].starts_with(cased) {
        return at;
    }
    text[..at].char_indices().rev().take_while(|(_, c)| cased(*c)).last().map_or(at, |(i, _)| i)
}

pub fn parse_key(key: &str) -> Option<(usize, usize)> {
    let (chapter, block) = key.rsplit_once('b')?.1.split_once('-')?;
    Some((chapter.parse().ok()?, block.parse().ok()?))
}

pub fn label((number, name): &(Option<u32>, String)) -> String {
    match number {
        Some(n) if name.is_empty() => format!("Chapter {n}"),
        Some(n) => format!("Chapter {n}, {name}"),
        None => name.clone(),
    }
}

/// The number and the name of each entry. One roman letter (`C. Auguste Dupin`) or a year is the number of a chapter
/// only after the number before it.
pub fn numbered_toc(toc: &[TocEntry]) -> Vec<(Option<u32>, String)> {
    let mut parsed: Vec<(Option<u32>, String)> = Vec::with_capacity(toc.len());
    for TocEntry { title, .. } in toc {
        let head = title.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default();
        let (number, name) = numbered(title);
        let unsure = |n: u32| matches!(head, "V" | "X" | "L" | "C" | "v" | "x" | "l" | "c") || n >= 1000 && !head.eq_ignore_ascii_case("chapter");
        let kept = number.is_none_or(|n| !unsure(n) || parsed.iter().any(|(before, _)| *before == Some(n - 1)));
        parsed.push(if kept { (number, name) } else { (None, title.clone()) });
    }
    parsed
}

fn numbered(title: &str) -> (Option<u32>, String) {
    let lower = title.to_lowercase();
    let rest = lower.strip_prefix("chapter ").map_or(title, |_| &title[8..]);
    let end = rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len());
    let (head, tail) = rest.split_at(end);
    let number = head.parse::<u32>().ok().or_else(|| roman(head));
    let named = lower.starts_with("chapter ") || tail.trim_start().starts_with(['.', ':', '—', '–']) || (tail.is_empty() && head.parse::<u32>().is_ok());
    // `1.1 Introduction`, `3:10 to Yuma`, `1914–1918`
    let section = tail.chars().nth(1).is_some_and(|c| c.is_ascii_digit()) && !tail.starts_with(char::is_whitespace);
    // `C. S. Lewis`
    let initials = head.len() == 1 && roman(head).is_some() && matches!(tail.strip_prefix('.').map(|name| name.trim_start().as_bytes()), Some([b'A'..=b'Z', b'.', ..]));
    match number {
        Some(n) if named && !section && !initials => {
            // The full stop of `.NET` or `...And Then` is part of the name.
            let begins = |at: usize, c: char| match c {
                '.' => tail[..at].ends_with(char::is_whitespace) && tail[at + 1..].starts_with(|c: char| !c.is_whitespace()),
                _ => !c.is_whitespace() && !",:;)]|/•·-‐‑‒–—―".contains(c),
            };
            let name = tail.char_indices().find(|&(at, c)| begins(at, c)).map_or(tail.len(), |(at, _)| at);
            (Some(n), tail[name..].to_string())
        }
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
        for (title, number, name) in [
            ("4. “Call Me Ishmael”", 4, "“Call Me Ishmael”"),
            ("Chapter 5: ‘Tis the Season", 5, "‘Tis the Season"),
            ("Chapter 3: (Untitled)", 3, "(Untitled)"),
            ("3. ¿Qué pasa?", 3, "¿Qué pasa?"),
            ("1. $100", 1, "$100"),
            ("3. ...And Then", 3, "...And Then"),
            ("Chapter 3. .NET Basics", 3, ".NET Basics"),
            ("4 .", 4, ""),
            ("CHAPTER I.—Down the Hole", 1, "Down the Hole"),
            ("Chapter 1 - Name", 1, "Name"),
            ("Chapter 1, Name", 1, "Name"),
            ("1. 2001: A Space Odyssey", 1, "2001: A Space Odyssey"),
        ] {
            assert_eq!(numbered(title), (Some(number), name.into()));
        }
        for title in ["1.1 Introduction", "2.10 Ownership", "Chapter 1.2 Types", "3:10 to Yuma", "1914–1918", "C. S. Lewis", "C.S. Lewis", "I. B. Singer"] {
            assert_eq!(numbered(title), (None, title.into()));
        }
    }

    #[test]
    fn a_letter_or_a_year_is_a_chapter_number_only_after_the_one_before() {
        let labels = |titles: &[&str]| -> Vec<String> {
            let toc: Vec<TocEntry> = titles.iter().map(|title| TocEntry { title: title.to_string(), chapter: 0, block: 0, depth: 0 }).collect();
            numbered_toc(&toc).iter().map(label).collect()
        };
        for titles in [&["L. Frank Baum", "C. Auguste Dupin", "V. Woolf"][..], &["1984", "1985", "1776: The War"]] {
            assert_eq!(labels(titles), titles);
        }
        assert_eq!(labels(&["I. One", "XLIX. The Hyena", "L. The Boat"]), ["Chapter 1, One", "Chapter 49, The Hyena", "Chapter 50, The Boat"]);
        assert_eq!(labels(&["999", "1000", "1001", "Chapter 1984"]), ["Chapter 999", "Chapter 1000", "Chapter 1001", "Chapter 1984"]);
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

        let (left, note, contents, read_on) = (r.place, Place { chapter: 3, block: 90, offset: 0 }, Place { chapter: 1, block: 0, offset: 0 }, Place { chapter: 1, block: 60, offset: 0 });
        r.leap(note);
        r.leap(contents);
        assert_eq!(r.back.unwrap().from, left, "two jumps in a row keep the first place");
        r.place = read_on;
        r.leap(note);
        assert_eq!(r.back.unwrap().from, read_on, "a jump after reading keeps the place of the reading");
        r.leap(read_on);
        assert!(r.back.is_none(), "a jump to the place that the reader left needs no way back");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_layout_decodes_a_picture_once_when_it_stops() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("ribbon-reader-resize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::open(&dir).unwrap();
        lib.db.add_book("pictures.epub", "epub", &crate::book::Meta::default(), (10, 0), None, 1000).unwrap();
        let row = lib.db.books().unwrap().remove(0);
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(300, 200).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let file = dir.join("pictures.epub");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
        zip.start_file("p.png", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(png.get_ref()).unwrap();
        zip.finish().unwrap();
        let book = Book { chapters: vec![crate::book::Chapter::default()], file, ..Book::default() };

        let (woke, wakes) = std::sync::mpsc::channel();
        let mut r = Reader::new(&lib, row, book, Place::default(), Some(Arc::new(move || woke.send(()).unwrap_or_default())));
        let wait_for = |r: &Reader, width: f32, size| {
            let mut decodes = 0;
            while r.picture("p.png", width).unwrap().size() != size {
                wakes.recv_timeout(Duration::from_secs(20)).unwrap();
                decodes += 1;
            }
            decodes
        };
        wait_for(&r, 50.0, (100, 67));
        wait_for(&r, 120.0, (240, 160));

        for width in 51..=75 {
            r.retype();
            r.next_round();
            assert!(r.picture("p.png", width as f32).unwrap().size().0 > 0, "a new width blanked the picture");
        }
        assert!(wait_for(&r, 75.0, (150, 100)) < 12, "the widths of a drag that nobody sees were decoded");
        assert_eq!(wait_for(&r, 120.0, (240, 160)), 0);

        r.retype();
        wait_for(&r, 400.0, (300, 200));
        assert_eq!(wait_for(&r, 500.0, (300, 200)), 0, "a picture is not larger than its file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_library_gets_the_page_numbers_of_the_new_layout() {
        let dir = std::env::temp_dir().join(format!("ribbon-reader-numbers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::open(&dir).unwrap();
        lib.db.add_book("long.epub", "epub", &crate::book::Meta::default(), (10, 0), None, 1000).unwrap();
        let row = lib.db.books().unwrap().remove(0);
        let block = crate::book::html::Block { text: "Call me Ishmael. ".repeat(20), ..Default::default() };
        let book = Book { chapters: vec![crate::book::Chapter { title: String::new(), blocks: vec![block; 300] }], ..Book::default() };
        let place = Place { chapter: 0, block: 200, offset: 0 };
        let mut r = Reader::new(&lib, row, book, place, None);
        let resize = |r: &mut Reader, width: f32| {
            r.column(0);
            r.window.set((width, 700.0));
            r.retype();
        };
        let number = |r: &Reader| {
            r.column(0);
            r.page_number(place) as u32
        };
        resize(&mut r, 500.0);
        r.toggle_bookmark(&lib, 0).unwrap();
        assert_eq!(r.bookmarks[0].page, number(&r));
        resize(&mut r, 400.0);
        r.picked = Some(Picked { start: place, end: Place { offset: 4, ..place }, text: "Call".into() });
        r.highlight(&lib, 0).unwrap();
        assert_eq!(r.highlights[0].page, number(&r));
        resize(&mut r, 300.0);
        assert_eq!(r.reading().1.page, number(&r));
        assert!(r.bookmarks[0].page < r.highlights[0].page && r.highlights[0].page < number(&r));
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

        let mut empty = Reader::new(&lib, row.clone(), Book { chapters: vec![crate::book::Chapter::default()], ..Book::default() }, Place::default(), None);
        assert!(empty.look.size >= SIZES.0);
        assert_eq!(empty.reading().0, 0.0);
        assert_eq!(empty.text_between(Place::default(), Place::default()), "");
        empty.turn(true);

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
            Rc::make_mut(&mut r.book).chapters[0].blocks[0].text = "hello ".repeat(words).trim().to_string();
            let ty = r.flow.borrow().ty;
            r.flow = Rc::new(RefCell::new(Flow::new(ty, &r.book)));
            if r.column(0).blocks[0].line_count() == 4 {
                break;
            }
            words += 1;
            assert!(words < 200);
        }
        assert_eq!(r.local_page(r.place), 0);
        r.turn(true);
        assert!(r.local_page(r.place) > 0, "unindented paragraph deadlocked turn(true)");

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

    fn open(name: &str, book: Book, waker: Option<Waker>) -> (std::path::PathBuf, Library, Reader) {
        let dir = std::env::temp_dir().join(format!("ribbon-reader-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::open(&dir).unwrap();
        lib.db.add_book("a.epub", "epub", &book.meta, (1000, book.words()), None, 1_000).unwrap();
        let row = lib.db.books().unwrap().remove(0);
        let reader = Reader::new(&lib, row, book, Place::default(), waker);
        (dir, lib, reader)
    }

    fn prose(chapters: &[&[&str]]) -> Book {
        let block = |text: &&str| crate::book::html::Block { kind: Kind::Para, text: (*text).into(), paragraph: true, ..Default::default() };
        Book { chapters: chapters.iter().map(|blocks| crate::book::Chapter { title: String::new(), blocks: blocks.iter().map(block).collect() }).collect(), ..Book::default() }
    }

    #[test]
    fn a_copy_of_preformatted_text_has_normal_spaces_and_its_indents() {
        let book = prose(&[&["if a:\n\u{a0}\u{a0}b"]]);
        let (start, end) = (Place::default(), Place { offset: usize::MAX, ..Place::default() });
        assert_eq!(html_between(&book, start, end), "<p style=\"white-space: pre-wrap\">if a:<br>  b</p>");
        let (dir, _, r) = open("copy", book, None);
        assert_eq!(r.text_between(start, end), "if a:   b");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_search_finds_what_the_page_shows() {
        let long = format!("{}he had little or no money\u{a0}in his purse{}", "Some years ago\u{a0}".repeat(12), " and nothing to do on shore".repeat(12));
        let mut book = prose(&[&["Don’t, said Brontë.", "one line\ntwo lines", "I am 7 years old", "Map of the whale grounds", &long, "İstanbul, İzmir, köy, iki", "Très tard, d’autres lettres. TRE\u{300}S. Un côté, la côte."]]);
        book.chapters[0].blocks[3].kind = Kind::Image;
        assert_eq!(book.words(), 3 + 4 + 5 + 4 + 9 + crate::book::count_words(&long));
        let (dir, _, mut r) = open("search", book, None);
        let mut found = |words: &str| -> Vec<(usize, String)> {
            r.find = TextEdit::new(words);
            r.search();
            r.found.iter().map(|hit| (hit.place.block, hit.marks.iter().map(|m| &hit.snippet[m.clone()]).collect())).collect()
        };
        let one = |block: usize, mark: &str| vec![(block, mark.to_string())];
        for (words, hits) in [
            ("don't", one(0, "Don’t")),
            ("DON’T", one(0, "Don’t")),
            ("bronte", one(0, "Brontë")),
            ("bronte\u{308}.", one(0, "Brontë.")),
            ("brontè", vec![]),
            ("tres", vec![(6, "Très".into()), (6, "tres".into()), (6, "tres".into()), (6, "TRE\u{300}S".into())]),
            ("très", vec![(6, "Très".into()), (6, "TRE\u{300}S".into())]),
            ("TRE\u{300}S", vec![(6, "Très".into()), (6, "TRE\u{300}S".into())]),
            ("côte", one(6, "côte")),
            ("un cote", one(6, "Un côté")),
            ("line two", one(1, "line two")),
            ("7", one(2, "7")),
            ("whale", vec![]),
            ("", vec![]),
            (" \u{301} ", vec![]),
            ("money in", one(4, "money\u{a0}in")),
            ("köy", one(5, "köy")),
            ("iki", one(5, "iki")),
        ] {
            assert_eq!(found(words), hits, "{words:?}");
        }
        let phrase = "and nothing to do on shore ".repeat(6);
        let marks = found(&phrase);
        assert!(marks.iter().all(|(_, mark)| mark.len() > 40 && phrase.starts_with(&format!("{mark} "))), "{marks:?}");
        found("money in");
        let snippet = &r.found[0].snippet;
        let inner = snippet.strip_prefix('…').and_then(|s| s.strip_suffix('…')).unwrap();
        let at = long.find(inner).unwrap();
        assert!(long[..at].ends_with(char::is_whitespace) && long[at + inner.len()..].starts_with(char::is_whitespace), "{snippet}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_words_before_the_place_where_a_book_opens_are_not_read() {
        let paragraph = "word ".repeat(100);
        let (dir, lib, mut r) = open("opens", prose(&[&[paragraph.trim(); 200]]), None);
        let mut opens = |block: usize| {
            let row = lib.db.books().unwrap().remove(0);
            r = Reader::new(&lib, row, Book::clone(&r.book), Place { block, ..Place::default() }, None);
            r.look.layout = Layout::Pages;
            r.retype();
            r.save(&lib, r.moved.get().time + 60).unwrap();
            let read = lib.db.reading().unwrap();
            (read[0].seconds, read[0].words)
        };
        assert_eq!(opens(150), (60, 0));
        // The last page is saved as 100% of the book.
        let last = opens(199);
        assert_eq!(opens(199), (180, last.1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_place_belongs_to_the_nearest_entry_of_an_unordered_contents_list() {
        let entry = |title: &str, chapter, block| crate::book::TocEntry { title: title.into(), chapter, block, depth: 0 };
        let mut book = prose(&[&["a", "b"], &["c", "d"]]);
        book.toc = vec![entry("One", 0, 1), entry("Two", 1, 0), entry("Late", 1, 1), entry("Cover", 0, 0)];
        let (dir, _, r) = open("toc", book, None);
        let labels = [(0, 0), (0, 1), (1, 0), (1, 1)].map(|(chapter, block)| r.label_at(Place { chapter, block, offset: 0 }));
        assert_eq!(labels, ["Cover", "One", "Two", "Late"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_excerpt_starts_with_a_whole_word() {
        assert_eq!(word_start("of regulating the", 6), 3);
        assert_eq!(word_start("regulating", 3), 0);
        assert_eq!(word_start("“regulating", 6), 3);
        assert_eq!(word_start("of regulating the", 14), 14);
        assert_eq!(word_start("a well-known man", 7), 7);
        assert_eq!(word_start("la révolution", 7), 3);
        assert_eq!(word_start("字字字字", 6), 6);
    }

    #[test]
    fn the_last_spread_of_a_book_has_no_time_left() {
        let long = "word ".repeat(350);
        let (dir, _, mut r) = open("last", prose(&[&["one"], &[long.trim()]]), None);
        r.look.layout = Layout::Pages;
        r.retype();
        r.go(Place { chapter: 1, block: 0, offset: 0 });
        assert!(r.words as u32 > WORDS_A_MINUTE);
        let (progress, reading) = r.reading();
        assert_eq!((progress, reading.minutes_left), (1.0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_write_keeps_the_note_and_the_reading_time() {
        let (dir, lib, mut r) = open("failed", prose(&[&["Call me Ishmael."]]), None);
        let other = rusqlite::Connection::open(dir.join(crate::library::DB_NAME)).unwrap();
        r.picked = Some(Picked { start: Place::default(), end: Place { offset: 4, ..Place::default() }, text: "Call".into() });
        let highlight = r.highlight(&lib, 1).unwrap().unwrap();
        r.note = Some(NoteDraft { highlight, edit: TextEdit::new("mine") });
        r.moved.set(Moved { time: 1_000, progress: 0.0, spare: 0.0 });
        other.execute_batch("CREATE TRIGGER a BEFORE UPDATE ON highlights BEGIN SELECT RAISE(ABORT, 'full'); END; CREATE TRIGGER b BEFORE INSERT ON reading BEGIN SELECT RAISE(ABORT, 'full'); END;").unwrap();
        assert!(r.save_note(&lib).is_err());
        assert_eq!(r.note.as_ref().map(|draft| draft.edit.text.as_str()), Some("mine"));
        assert!(r.save(&lib, 1_100).is_err());

        other.execute_batch("DROP TRIGGER a; DROP TRIGGER b;").unwrap();
        r.save_note(&lib).unwrap();
        assert!(r.note.is_none());
        assert_eq!(lib.db.highlights(None).unwrap()[0].note, "mine");
        r.save(&lib, 1_200).unwrap();
        assert_eq!(lib.db.reading().unwrap()[0].seconds, 200);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrolling_saves_the_place_once_a_minute() {
        let (dir, lib, mut r) = open("scroll", prose(&[&["one"; 50]]), None);
        let kept = || lib.db.books().unwrap()[0].place.block;
        r.saved.set(1_000);
        r.place.block = 20;
        r.keep_moving(&lib, 1_059).unwrap();
        assert_eq!(kept(), 0);
        r.place.block = 30;
        r.keep_moving(&lib, 1_060).unwrap();
        assert_eq!(kept(), 30);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pictures_stay_while_they_show_and_through_a_resize() {
        use std::io::Write;
        let file = std::env::temp_dir().join(format!("ribbon-pictures-{}.epub", std::process::id()));
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(600, 400, image::Rgba([200, 20, 20, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let png = png.into_inner();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
        let names: Vec<String> = (0..30).map(|i| format!("{i}.png")).collect();
        for name in &names {
            zip.start_file(name.as_str(), zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(&png).unwrap();
        }
        zip.start_file("broken.png", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(&png[..60]).unwrap();
        zip.finish().unwrap();

        let (woken, wakes) = std::sync::mpsc::channel();
        let woken = Mutex::new(woken);
        let waker: Waker = Arc::new(move || woken.lock().unwrap().send(()).unwrap_or_default());
        let (dir, _, r) = open("pictures", Book { file: file.clone(), ..prose(&[&["one"]]) }, Some(waker));
        let wait = || wakes.recv_timeout(std::time::Duration::from_secs(20)).unwrap();
        let width = |pixels: Option<Pixels>| pixels.unwrap().size().0;

        names.iter().for_each(|name| drop(r.picture(name, 50.0)));
        names.iter().for_each(|_| wait());
        for _ in 0..3 {
            r.next_round();
            assert!(names.iter().all(|name| width(r.picture(name, 50.0)) == 100));
        }

        for step in 1..=90 {
            r.next_round();
            assert!(width(r.picture("0.png", 50.0 + step as f32)) >= 100);
            assert!(r.pictures.borrow().shown.iter().filter(|s| !s.load.shows()).count() <= 2);
        }
        while width(r.picture("0.png", 140.0)) != 280 {
            wait();
        }

        assert!(r.picture("broken.png", 50.0).is_some());
        while r.picture("broken.png", 50.0).is_some() {
            wait();
        }
        assert!(r.picture("broken.png", 51.0).is_none());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn the_typeface_of_a_book_is_the_family_with_a_regular_face() {
        let [regular, italic, other] = [include_bytes!("../../assets/fonts/Inter.ttf").to_vec(), include_bytes!("../../assets/fonts/Inter-Italic.ttf").to_vec(), include_bytes!("../../assets/fonts/Newsreader-Italic.ttf").to_vec()];
        assert_eq!([&regular, &italic, &other].map(|font| is_regular(font)), [true, false, false]);
        assert_eq!(publisher_family(&[other.clone(), italic, regular]), Some("Inter"));
        assert_eq!(publisher_family(&[b"no font".to_vec(), other]), Some("Newsreader"));
        assert!(!is_regular(b"\0\x01\0\0\xff\xff"));
    }

    #[test]
    fn a_full_last_page_is_the_end_of_the_book() {
        let dir = std::env::temp_dir().join(format!("ribbon-reader-end-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::open(&dir).unwrap();
        lib.db.set_setting("look", &serde_json::to_string(&Look { layout: Layout::Pages, ..Look::default() }).unwrap()).unwrap();
        lib.db.add_book("full.epub", "epub", &crate::book::Meta::default(), (10, 0), None, 1000).unwrap();
        let row = lib.db.books().unwrap().remove(0);
        for (width, pages) in [(700.0, 1), (1440.0, 2)] {
            let mut r = Reader::new(&lib, row.clone(), Book::default(), Place::default(), None);
            r.window.set((width, 700.0));
            let spread = r.spread();
            assert_eq!(spread.pages, pages);
            let rows = (spread.height / r.look.line()) as usize * pages * 2;
            let blocks = vec![
                crate::book::html::Block { text: vec!["whale"; rows].join("\n"), paragraph: true, ..Default::default() },
                crate::book::html::Block { kind: Kind::Break, ..Default::default() },
            ];
            r = Reader::new(&lib, row.clone(), Book { chapters: vec![crate::book::Chapter { title: String::new(), blocks }], ..Book::default() }, Place::default(), None);
            r.window.set((width, 700.0));
            r.retype();
            assert!(r.reading().0 < 1.0);
            r.turn(true);
            assert_eq!(r.local_page(r.place), pages);
            assert_eq!(r.reading().0, 1.0);
            assert_eq!(r.page_counts(0).1, pages * 2);
            r.go(Place { chapter: 0, block: 1, offset: 0 });
            assert_eq!(r.local_page(r.place), pages);

            let rows = (spread.height / (r.look.line() * 0.8).round()) as usize * pages;
            for (rows, turns) in [(rows, 0), (rows + 1, 1)] {
                let blocks = vec![crate::book::html::Block { text: vec!["whale"; rows].join("\n"), small: true, ..Default::default() }];
                r = Reader::new(&lib, row.clone(), Book { chapters: vec![crate::book::Chapter { title: String::new(), blocks }], ..Book::default() }, Place::default(), None);
                r.window.set((width, 700.0));
                r.retype();
                assert_eq!(r.reading().0 < 1.0, turns > 0);
                r.turn(true);
                assert_eq!(r.local_page(r.place), turns * pages);
                assert_eq!(r.reading().0, 1.0);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
