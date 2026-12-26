use crate::book::{self, html::find_byte};
use crate::fetch::Fetch;
use crate::find::Find;
use crate::hash::{FastMap, FastSet};
use crate::library::Library;
use crate::library::backup;
use crate::library::db::{BookId, BookRow, Db, Highlight, Named, Read, Status};
use crate::library::search::{Context, Query, contains_ci};
use crate::library::text::{Indexer, Listed, Progress};
use crate::reader::Reader;
use crate::text_search::TextSearch;
use image::{RgbImage, RgbaImage};
use rune::{Pixels, TextEdit, Waker};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::hash::Hasher;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Screen {
    FirstRun,
    Library,
    Reader,
    States,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Nav {
    All,
    Reading,
    Want,
    Finished,
    Highlights,
    Text,
    Stats,
    Shelf(String),
    Series(String),
    Search(i64),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum SortBy {
    Opened,
    Added,
    Title,
    Author,
    Series,
    Tags,
    Rating,
    Format,
    Words,
    Column(i64),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sort {
    pub by: SortBy,
    pub down: bool,
}

pub enum Sheet {
    Remove(Vec<BookId>),
    Stats(BookId),
    BackupFailed(String),
    Edit(Box<EditForm>),
    Name(Naming, TextEdit),
}

#[derive(Clone, PartialEq)]
pub enum Naming {
    Shelf(Vec<BookId>),
    Search,
    Column,
    Backup,
    Restore { books_only: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Backup {
    Off,
    Saved(Option<i64>),
    Saving,
    Failed(String),
}

pub struct EditForm {
    pub ids: Vec<BookId>,
    pub title: TextEdit,
    pub author: TextEdit,
    pub series: TextEdit,
    pub number: TextEdit,
    pub tags: TextEdit,
    pub rating: Option<u8>,
    pub status: Option<Status>,
    pub columns: Vec<(i64, String, TextEdit)>,
}

#[derive(Default)]
pub struct Data {
    pub books: Vec<BookRow>,
    pub shelves: Vec<String>,
    pub searches: Vec<Named>,
    pub columns: Vec<Named>,
    pub highlights: Vec<Highlight>,
    pub reading: Vec<Read>,
}

#[derive(Default)]
pub struct Index {
    pub book_pos: FastMap<BookId, usize>,
    pub columns: Vec<(i64, String)>,
    pub total_size: u64,
    pub reading: usize,
    pub want: usize,
    pub finished: usize,
    pub by_shelf: FastMap<String, usize>,
    pub series: Vec<(String, usize)>,
    pub by_search: FastMap<i64, usize>,
    pub total_read_seconds: i64,
    pub pace: crate::views::Pace,
}

#[derive(Default)]
struct CoverCache {
    map: FastMap<BookId, Vec<Cover>>,
    order: VecDeque<BookId>,
    worker: Option<Sender<(BookId, Cover)>>,
}

#[derive(Clone)]
struct Cover {
    /// In points.
    frame: (f32, f32),
    /// The frame in device pixels, or none for the full picture.
    size: Option<(u32, u32)>,
    pixels: Pixels,
}

impl CoverCache {
    fn insert(&mut self, id: BookId, cover: Cover) {
        let sizes = self.map.entry(id).or_default();
        if !sizes.is_empty() {
            self.order.retain(|&k| k != id);
        }
        // The full picture serves each frame, and after a zoom the old size of a frame has no more use.
        sizes.retain(|old| cover.size.is_some() && old.frame != cover.frame);
        sizes.push(cover);
        self.order.push_back(id);
        while self.map.len() > COVERS_KEPT {
            let Some(old) = self.order.pop_front() else { break };
            self.map.remove(&old);
        }
    }

    fn remove(&mut self, id: BookId) {
        self.map.remove(&id);
        self.order.retain(|&k| k != id);
    }
}

const COVERS_KEPT: usize = 256;

#[derive(Default)]
struct ShownCache {
    data_rev: u64,
    nav: Option<Nav>,
    shelf: Option<String>,
    query: String,
    sort: Option<Sort>,
    indices: Rc<Vec<usize>>,
    hero: Option<(usize, usize)>,
    rev: u64,
}

pub struct HighlightsView {
    pub total_highlights: usize,
    pub total_notes: usize,
    pub groups: Rc<Vec<(usize, Vec<usize>)>>,
    pub rev: u64,
}

#[derive(Default)]
struct HighlightsCache {
    data_rev: u64,
    query: String,
    total_highlights: usize,
    total_notes: usize,
    groups: Rc<Vec<(usize, Vec<usize>)>>,
    rev: u64,
}

#[derive(Clone)]
pub struct BookStat {
    pub book_idx: usize,
    pub seconds: i64,
    pub words: i64,
    pub days: usize,
    pub last_day: Option<i32>,
}

#[derive(Default)]
struct BookSum {
    seconds: i64,
    words: i64,
    days: usize,
    last_day: i32,
}

pub struct StatsView {
    pub total_seconds: i64,
    pub total_words: i64,
    pub total_days: usize,
    pub streak: usize,
    pub today_seconds: i64,
    pub week_seconds: i64,
    pub finished: usize,
    pub days_30: [i64; 30],
    pub books: Rc<Vec<BookStat>>,
    pub rev: u64,
}

#[derive(Default)]
struct StatsCache {
    data_rev: u64,
    today: i32,
    total_seconds: i64,
    total_words: i64,
    total_days: usize,
    streak: usize,
    today_seconds: i64,
    week_seconds: i64,
    finished: usize,
    days_30: [i64; 30],
    books: Rc<Vec<BookStat>>,
    rev: u64,
}

/// The books that the pointer carries to a shelf.
pub struct Carried {
    pub books: Vec<BookId>,
    pub at: [f32; 2],
    pub over: Option<String>,
}

pub struct App {
    pub now: i64,
    pub screen: Screen,
    pub home: PathBuf,
    pub location: PathBuf,
    pub lib: Option<Library>,
    pub data: Data,
    pub data_rev: u64,
    pub index: Index,
    pub nav: Nav,
    pub zoom: f32,
    pub table: bool,
    pub grid_sort: Sort,
    pub series_sort: Sort,
    pub table_sort: Option<Sort>,
    pub search: TextEdit,
    pub highlight_search: TextEdit,
    pub shelf: Option<String>,
    pub selected: BTreeSet<BookId>,
    pub anchor: Option<BookId>,
    pub carried: Option<Carried>,
    pub pointed: Option<i32>,
    pub year: Option<i32>,
    pub folded: BTreeSet<String>,
    covers: RefCell<CoverCache>,
    shown_cache: RefCell<ShownCache>,
    highlights_cache: RefCell<HighlightsCache>,
    stats_cache: RefCell<StatsCache>,
    pub covers_width: Cell<f32>,
    /// Device pixels per point, with the zoom.
    pub scale: Cell<f32>,
    pub hover: Option<&'static str>,
    pub sheet: Option<Sheet>,
    pub reader: Option<Reader>,
    pub fetch: Option<Fetch>,
    pub find: Option<Find>,
    pub incoming: VecDeque<PathBuf>,
    pub incoming_total: usize,
    pub notice: Option<String>,
    backup: Arc<Mutex<Backup>>,
    keeping: Arc<AtomicBool>,
    ask_backup: Option<std::sync::mpsc::Sender<()>>,
    backup_seen: Backup,
    restoring: Option<Receiver<Result<PathBuf, String>>>,
    indexer: Option<Indexer>,
    pub text: Option<TextSearch>,
    pub waker: Option<Waker>,
    pub demo: bool,
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn config_file() -> Option<PathBuf> {
    Some(rune::dirs::AppDirs::new("Ribbon")?.config().join("config.json"))
}

/// The full-text index of a library is in the cache folder, not in the library, so that the backup and file sync do not carry it.
fn index_file(root: &Path) -> Option<PathBuf> {
    let mut hasher = crate::hash::FastHasher::default();
    hasher.write(root.as_os_str().as_encoded_bytes());
    Some(rune::dirs::AppDirs::new("Ribbon")?.cache().join("search").join(format!("{:016x}.db", hasher.finish())))
}

impl App {
    pub fn blank(home: PathBuf) -> App {
        App {
            now: now(),
            screen: Screen::FirstRun,
            location: home.join("Books").join("Ribbon"),
            home,
            lib: None,
            data: Data::default(),
            data_rev: 0,
            index: Index::default(),
            nav: Nav::All,
            zoom: 1.0,
            table: false,
            grid_sort: Sort { by: SortBy::Opened, down: true },
            series_sort: Sort { by: SortBy::Series, down: false },
            table_sort: None,
            search: TextEdit::new(""),
            highlight_search: TextEdit::new(""),
            shelf: None,
            selected: BTreeSet::new(),
            anchor: None,
            carried: None,
            pointed: None,
            year: None,
            folded: BTreeSet::new(),
            covers: RefCell::new(CoverCache::default()),
            shown_cache: RefCell::new(ShownCache::default()),
            highlights_cache: RefCell::new(HighlightsCache::default()),
            stats_cache: RefCell::new(StatsCache::default()),
            covers_width: Cell::new(1096.0),
            scale: Cell::new(1.0),
            hover: None,
            sheet: None,
            reader: None,
            fetch: None,
            find: None,
            incoming: VecDeque::new(),
            incoming_total: 0,
            notice: None,
            backup: Arc::new(Mutex::new(Backup::Off)),
            keeping: Arc::new(AtomicBool::new(false)),
            ask_backup: None,
            backup_seen: Backup::Off,
            restoring: None,
            indexer: None,
            text: None,
            waker: None,
            demo: false,
        }
    }

    pub fn launch() -> App {
        let home = rune::dirs::home().unwrap_or_else(|| PathBuf::from("."));
        let mut app = App::blank(home);
        let saved = config_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
        let root = saved.and_then(|v| v["library"].as_str().map(PathBuf::from));
        if let Some(root) = root.filter(|r| r.join(crate::library::DB_NAME).exists()) {
            app.open_library(&root);
        }
        app
    }

    pub fn open_library(&mut self, root: &Path) {
        let from_backup = !root.join(crate::library::DB_NAME).exists() && root.join(backup::RECORDS).exists();
        match Library::open(root) {
            Ok(lib) => {
                let read = lib.sync(self.time()).and_then(|()| if from_backup { backup::import(&lib) } else { Ok(()) });
                if let Err(e) = read {
                    self.notice = Some(e);
                }
                self.table = lib.db.setting("layout").as_deref() == Some("table");
                if let Some(zoom) = lib.db.setting("zoom").and_then(|zoom| zoom.parse::<f32>().ok()).filter(|z| z.is_finite()) {
                    self.zoom = zoom.clamp(0.8, 1.3);
                }
                self.folded = lib.db.setting("folded").unwrap_or_default().split('|').filter(|title| !title.is_empty()).map(String::from).collect();
                self.lib = Some(lib);
                self.ask_backup = None;
                self.keeping = Arc::new(AtomicBool::new(false));
                self.backup = Arc::new(Mutex::new(Backup::Off));
                self.backup_seen = Backup::Off;
                self.covers.borrow_mut().worker = None;
                self.covers.borrow_mut().map.clear();
                self.covers.borrow_mut().order.clear();
                self.indexer = None;
                self.text = None;
                self.screen = Screen::Library;
                self.refresh();
                self.resume_backup();
            }
            Err(e) => self.notice = Some(e),
        }
    }

    pub fn create_library(&mut self) {
        let root = self.location.clone();
        self.open_library(&root);
        if self.lib.is_none() || self.demo {
            return;
        }
        let saved = config_file().and_then(|file| {
            std::fs::create_dir_all(file.parent()?).ok()?;
            std::fs::write(file, serde_json::json!({ "library": root }).to_string()).ok()
        });
        if saved.is_none() {
            self.notice = Some("Ribbon could not remember where the library is.".into());
        }
    }

    pub fn backup(&self) -> Backup {
        self.backup.lock().map_or(Backup::Off, |state| state.clone())
    }

    pub fn resume_backup(&mut self) {
        if self.waker.is_some() && self.lib.as_ref().is_some_and(|lib| backup::is_on(&lib.root)) {
            self.keep_backup(None);
        }
    }

    pub fn keep_backup(&mut self, create: Option<String>) {
        const LOOK: std::time::Duration = std::time::Duration::from_secs(600);
        const DAY: i64 = 86_400;
        let Some(root) = self.lib.as_ref().map(|lib| lib.root.clone()) else { return };
        if self.demo || self.keeping.swap(true, Ordering::Relaxed) {
            return;
        }
        let (ask, asked) = std::sync::mpsc::channel();
        self.ask_backup = Some(ask);
        let (state, keeping, waker) = (self.backup.clone(), self.keeping.clone(), self.waker.clone());
        std::thread::spawn(move || {
            let tell = |next: Backup| {
                if let Ok(mut state) = state.lock() {
                    *state = next;
                }
                if let Some(wake) = &waker {
                    wake();
                }
            };
            let mut create = create;
            if create.is_none() {
                tell(Backup::Saved(backup::last(&root)));
            }
            let mut waits = false;
            loop {
                let asked_for = match (create.is_some(), waits) {
                    (true, _) => true,
                    (false, false) => false,
                    (false, true) => match asked.recv_timeout(LOOK) {
                        Ok(()) => true,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            keeping.store(false, Ordering::Relaxed);
                            return;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => false,
                    },
                };
                waits = true;
                let due = backup::last(&root).is_none_or(|at| now() - at >= DAY);
                if !asked_for && !due {
                    continue;
                }
                tell(Backup::Saving);
                let saved = Library::open(&root).and_then(|lib| match create.take() {
                    Some(name) => backup::start(&lib, &name, now()),
                    None => backup::save(&lib, now()),
                });
                match saved {
                    Ok(()) => tell(Backup::Saved(Some(now()))),
                    Err(why) => {
                        tell(Backup::Failed(why));
                        if !backup::is_on(&root) {
                            keeping.store(false, Ordering::Relaxed);
                            return;
                        }
                    }
                }
            }
        });
    }

    pub fn back_up_soon(&mut self) -> bool {
        if let Some(ask) = &self.ask_backup {
            let _ = ask.send(());
        }
        self.resume_backup();
        self.lib.as_ref().is_some_and(|lib| backup::is_on(&lib.root))
    }

    pub fn backup_news(&mut self) -> bool {
        let now = self.backup();
        let news = now != self.backup_seen;
        self.backup_seen = now;
        news
    }

    pub fn restore(&mut self, repository: String, books_only: bool) {
        let (send, done) = std::sync::mpsc::channel();
        let (into, waker) = (self.location.clone(), self.waker.clone());
        self.notice = Some(format!("Fetching {repository} from GitHub…"));
        self.restoring = Some(done);
        std::thread::spawn(move || {
            let _ = send.send(backup::restore(&repository, &into, books_only).map(|()| into));
            if let Some(wake) = waker {
                wake();
            }
        });
    }

    pub fn finish_restore(&mut self) -> bool {
        let Some(fetched) = self.restoring.as_ref().and_then(|done| done.try_recv().ok()) else { return false };
        self.restoring = None;
        match fetched {
            Ok(root) => {
                self.notice = None;
                self.location = root;
                self.create_library();
            }
            Err(e) => self.notice = Some(e),
        }
        true
    }

    pub fn refresh(&mut self) {
        let Some(lib) = &self.lib else { return };
        let db = &lib.db;
        self.data = Data {
            books: db.books().unwrap_or_default(),
            shelves: lib.shelves(),
            searches: db.searches().unwrap_or_default(),
            columns: db.columns().unwrap_or_default(),
            highlights: db.highlights(None).unwrap_or_default(),
            reading: db.reading().unwrap_or_default(),
        };
        self.data_rev += 1;
        self.rebuild_index();
        self.selected.retain(|id| self.index.book_pos.contains_key(id));
        self.keep_text_index();
    }

    pub fn keep_text_index(&mut self) {
        if self.demo || self.waker.is_none() {
            return;
        }
        let Some(root) = self.lib.as_ref().map(|lib| lib.root.clone()) else { return };
        if self.indexer.is_none() {
            let Some(file) = index_file(&root) else { return };
            let reading = Arc::new(Mutex::new(Progress::default()));
            let (told, waker) = (reading.clone(), self.waker.clone());
            self.text = Some(TextSearch::start(&file, reading, self.waker.clone()));
            self.indexer = Some(Indexer::start(file, root, move |progress| {
                if let Ok(mut reading) = told.lock() {
                    *reading = progress;
                }
                if let Some(wake) = &waker {
                    wake();
                }
            }));
        }
        let books = self.data.books.iter().map(|b| Listed { id: b.id, path: b.path.clone(), size: b.size }).collect();
        if let Some(indexer) = &mut self.indexer {
            indexer.keep(books);
        }
    }

    fn rebuild_index(&mut self) {
        let mut book_pos = FastMap::with_capacity_and_hasher(self.data.books.len(), Default::default());
        let mut total_size = 0u64;
        let mut reading = 0usize;
        let mut want = 0usize;
        let mut finished = 0usize;
        let mut by_shelf: FastMap<String, usize> = FastMap::default();
        let mut by_series: FastMap<&str, usize> = FastMap::default();
        for (i, b) in self.data.books.iter().enumerate() {
            book_pos.insert(b.id, i);
            total_size += b.size;
            match b.status {
                Status::Reading => reading += 1,
                Status::Want => want += 1,
                Status::Finished => finished += 1,
                Status::None => {}
            }
            let shelf = b.shelf();
            if let Some(c) = by_shelf.get_mut(shelf) {
                *c += 1;
            } else {
                by_shelf.insert(shelf.to_string(), 1);
            }
            if !b.series.is_empty() {
                *by_series.entry(b.series.as_str()).or_insert(0) += 1;
            }
        }
        let mut series: Vec<(String, usize)> = by_series.into_iter().map(|(s, c)| (s.to_string(), c)).collect();
        series.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let columns: Vec<(i64, String)> = self.data.columns.iter().map(|c| (c.id, c.name.to_lowercase().replace(' ', "-"))).collect();
        let cx = Context { columns: &columns, now: self.time() };
        let mut by_search = FastMap::with_capacity_and_hasher(self.data.searches.len(), Default::default());
        for saved in &self.data.searches {
            let q = Query::parse(&saved.query);
            let count = self.data.books.iter().filter(|b| q.matches(b, &cx)).count();
            by_search.insert(saved.id, count);
        }
        let total_read_seconds: i64 = self.data.reading.iter().map(|r| r.seconds).sum();
        let pace = crate::views::Pace::of(&self.data.reading);
        self.index = Index {
            book_pos,
            columns,
            total_size,
            reading,
            want,
            finished,
            by_shelf,
            series,
            by_search,
            total_read_seconds,
            pace,
        };
    }

    pub fn drop_cover(&self, id: BookId) {
        self.covers.borrow_mut().remove(id);
    }

    pub fn cover(&self, book: &BookRow, w: f32, h: f32) -> Option<Pixels> {
        if !book.has_cover {
            return None;
        }
        let [wide, high] = [w, h].map(|points| points * self.scale.get());
        // Rune rounds each edge to a device pixel, so a size that is not whole changes with the place on the screen.
        let whole = [wide, high].iter().all(|v| (v - v.round()).abs() < 0.01);
        let size = whole.then(|| (wide.round() as u32, high.round() as u32));
        let mut cache = self.covers.borrow_mut();
        let sizes = cache.map.get(&book.id).map_or(&[][..], Vec::as_slice);
        if let Some(cover) = sizes.iter().find(|cover| cover.size.is_none_or(|kept| Some(kept) == size)) {
            return Some(cover.pixels.clone());
        }
        let lib = self.lib.as_ref()?;
        let cover = Cover { frame: (w, h), size, pixels: Pixels::new() };
        if self.waker.is_some() {
            // A cover at the wrong size is better than a blank one until the worker is done.
            if let Some((w, h, rgba)) = sizes.iter().max_by_key(|cover| cover.pixels.size()).and_then(|cover| cover.pixels.to_rgba()) {
                cover.pixels.set(w, h, rgba);
            }
            let sender = cache.worker.get_or_insert_with(|| spawn_cover_workers(lib.root.join(crate::library::DB_NAME)));
            let _ = sender.send((book.id, cover.clone()));
        } else {
            cover.decode(&lib.db.cover(book.id).ok().flatten()?)?;
        }
        let pixels = cover.pixels.clone();
        cache.insert(book.id, cover);
        Some(pixels)
    }

    pub fn book(&self, id: BookId) -> Option<&BookRow> {
        let &i = self.index.book_pos.get(&id)?;
        self.data.books.get(i)
    }

    pub fn time(&self) -> i64 {
        if self.demo { self.now } else { now() }
    }

    pub fn nav_count(&self, nav: &Nav) -> usize {
        match nav {
            Nav::All | Nav::Stats => self.data.books.len(),
            Nav::Reading => self.index.reading,
            Nav::Want => self.index.want,
            Nav::Finished => self.index.finished,
            Nav::Highlights => self.data.highlights.len(),
            Nav::Text => 0,
            Nav::Shelf(shelf) => self.index.by_shelf.get(shelf.as_str()).copied().unwrap_or(0),
            Nav::Series(series) => self.index.series.binary_search_by(|(s, _)| s.as_str().cmp(series.as_str())).map_or(0, |i| self.index.series[i].1),
            Nav::Search(id) => self.index.by_search.get(id).copied().unwrap_or(0),
        }
    }

    pub fn sort(&self) -> Sort {
        let in_series = matches!(self.nav, Nav::Series(_));
        if !self.table {
            return if in_series { self.series_sort } else { self.grid_sort };
        }
        let by = match self.nav {
            Nav::Reading => SortBy::Opened,
            Nav::Series(_) => SortBy::Series,
            _ => SortBy::Added,
        };
        self.table_sort.unwrap_or(Sort { by, down: !in_series })
    }

    pub fn shown_indices(&self) -> (Rc<Vec<usize>>, u64) {
        let (indices, rev, _) = self.shown_with_hero();
        (indices, rev)
    }

    pub fn shown_with_hero(&self) -> (Rc<Vec<usize>>, u64, Option<(usize, usize)>) {
        let sort = self.sort();
        {
            let cache = self.shown_cache.borrow();
            if cache.data_rev == self.data_rev
                && cache.nav.as_ref() == Some(&self.nav)
                && cache.shelf == self.shelf
                && cache.query == self.search.text
                && cache.sort == Some(sort)
            {
                return (cache.indices.clone(), cache.rev, cache.hero);
            }
        }
        let cx = Context { columns: &self.index.columns, now: self.time() };
        let saved = match &self.nav {
            Nav::Search(id) => self.data.searches.iter().find(|s| s.id == *id).map(|s| Query::parse(&s.query)),
            _ => None,
        };
        let query = Query::parse(&self.search.text);
        let shelf_filter = self.shelf.as_deref();
        let mut indices: Vec<usize> = self
            .data
            .books
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                let in_nav = match &self.nav {
                    Nav::All | Nav::Highlights | Nav::Text | Nav::Stats => true,
                    Nav::Reading => b.status == Status::Reading,
                    Nav::Want => b.status == Status::Want,
                    Nav::Finished => b.status == Status::Finished,
                    Nav::Shelf(shelf) => b.shelf() == shelf,
                    Nav::Series(series) => b.series == *series,
                    Nav::Search(_) => saved.as_ref().is_some_and(|q| q.matches(b, &cx)),
                };
                in_nav && shelf_filter.is_none_or(|s| b.shelf() == s) && (query.is_empty() || query.matches(b, &cx))
            })
            .map(|(i, _)| i)
            .collect();
        let books = &self.data.books;
        indices.sort_by(|&ai, &bi| {
            let order = compare(&books[ai], &books[bi], sort.by);
            if sort.down { order.reverse() } else { order }
        });
        let hero = if self.search.text.trim().is_empty() && matches!(self.nav, Nav::All | Nav::Reading) {
            indices.iter().copied().enumerate().find(|&(_, i)| {
                let b = &books[i];
                b.status == Status::Reading && b.opened.is_some()
            })
        } else {
            None
        };
        let mut cache = self.shown_cache.borrow_mut();
        cache.data_rev = self.data_rev;
        cache.nav = Some(self.nav.clone());
        cache.shelf = self.shelf.clone();
        cache.query.clear();
        cache.query.push_str(&self.search.text);
        cache.sort = Some(sort);
        cache.indices = Rc::new(indices);
        cache.hero = hero;
        cache.rev += 1;
        (cache.indices.clone(), cache.rev, cache.hero)
    }

    pub fn highlights_view(&self) -> HighlightsView {
        {
            let cache = self.highlights_cache.borrow();
            if cache.data_rev == self.data_rev && cache.query == self.highlight_search.text {
                return HighlightsView {
                    total_highlights: cache.total_highlights,
                    total_notes: cache.total_notes,
                    groups: cache.groups.clone(),
                    rev: cache.rev,
                };
            }
        }
        let needle = self.highlight_search.text.trim().to_lowercase();
        let ascii = needle.is_ascii();
        let mut total_highlights = 0usize;
        let mut total_notes = 0usize;
        let mut by_book: FastMap<BookId, (i64, Vec<usize>)> = FastMap::default();
        for (i, h) in self.data.highlights.iter().enumerate() {
            if !needle.is_empty() && !contains_ci(&h.text, &needle, ascii) && !contains_ci(&h.note, &needle, ascii) {
                continue;
            }
            total_highlights += 1;
            if !h.note.is_empty() {
                total_notes += 1;
            }
            let entry = by_book.entry(h.book).or_insert((i64::MIN, Vec::new()));
            if h.created > entry.0 {
                entry.0 = h.created;
            }
            entry.1.push(i);
        }
        let mut ranked: Vec<(i64, usize, Vec<usize>)> = Vec::with_capacity(by_book.len());
        for (book_id, (newest, list)) in by_book {
            if let Some(&book_idx) = self.index.book_pos.get(&book_id) {
                ranked.push((newest, book_idx, list));
            }
        }
        ranked.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let groups: Rc<Vec<(usize, Vec<usize>)>> = Rc::new(ranked.into_iter().map(|(_, book_idx, list)| (book_idx, list)).collect());
        let mut cache = self.highlights_cache.borrow_mut();
        cache.data_rev = self.data_rev;
        cache.query.clear();
        cache.query.push_str(&self.highlight_search.text);
        cache.total_highlights = total_highlights;
        cache.total_notes = total_notes;
        cache.groups = groups.clone();
        cache.rev += 1;
        HighlightsView { total_highlights, total_notes, groups, rev: cache.rev }
    }

    pub fn stats_view(&self, today: i32) -> StatsView {
        {
            let cache = self.stats_cache.borrow();
            if cache.data_rev == self.data_rev && cache.today == today {
                return StatsView {
                    total_seconds: cache.total_seconds,
                    total_words: cache.total_words,
                    total_days: cache.total_days,
                    streak: cache.streak,
                    today_seconds: cache.today_seconds,
                    week_seconds: cache.week_seconds,
                    finished: cache.finished,
                    days_30: cache.days_30,
                    books: cache.books.clone(),
                    rev: cache.rev,
                };
            }
        }
        let mut total_seconds = 0i64;
        let mut total_words = 0i64;
        let mut today_seconds = 0i64;
        let mut week_seconds = 0i64;
        let mut days_30 = [0i64; 30];
        let is_ordered = self.data.reading.windows(2).all(|w| w[0].day <= w[1].day);
        let (total_days, streak, mut books) = if is_ordered {
            let mut all_days: Vec<i32> = Vec::new();
            let mut per_book: FastMap<BookId, BookSum> = FastMap::default();
            for read in &self.data.reading {
                total_seconds += read.seconds;
                total_words += read.words;
                if read.seconds > 0 && all_days.last() != Some(&read.day) {
                    all_days.push(read.day);
                }
                if let Some(ago) = today.checked_sub(read.day) {
                    if ago == 0 {
                        today_seconds += read.seconds;
                    }
                    if (0..7).contains(&ago) {
                        week_seconds += read.seconds;
                    }
                    if let Ok(ago) = usize::try_from(ago)
                        && let Some(slot) = 29usize.checked_sub(ago).and_then(|i| days_30.get_mut(i))
                    {
                        *slot += read.seconds;
                    }
                }
                let sum = per_book.entry(read.book).or_default();
                sum.seconds += read.seconds;
                sum.words += read.words;
                if read.seconds > 0 && (sum.days == 0 || read.day != sum.last_day) {
                    sum.days += 1;
                    sum.last_day = read.day;
                }
            }
            let streak = streak_sorted(&all_days, today);
            let books: Vec<BookStat> = per_book
                .into_iter()
                .filter_map(|(id, BookSum { seconds, words, days, last_day })| {
                    if seconds <= 0 {
                        return None;
                    }
                    let &book_idx = self.index.book_pos.get(&id)?;
                    Some(BookStat { book_idx, seconds, words, days, last_day: (days > 0).then_some(last_day) })
                })
                .collect();
            (all_days.len(), streak, books)
        } else {
            let mut all_days: Vec<i32> = Vec::new();
            let mut per_book: FastMap<BookId, (i64, i64, FastSet<i32>)> = FastMap::default();
            for read in &self.data.reading {
                total_seconds += read.seconds;
                total_words += read.words;
                if read.seconds > 0 {
                    all_days.push(read.day);
                }
                if let Some(ago) = today.checked_sub(read.day) {
                    if ago == 0 {
                        today_seconds += read.seconds;
                    }
                    if (0..7).contains(&ago) {
                        week_seconds += read.seconds;
                    }
                    if let Ok(ago) = usize::try_from(ago)
                        && let Some(slot) = 29usize.checked_sub(ago).and_then(|i| days_30.get_mut(i))
                    {
                        *slot += read.seconds;
                    }
                }
                let entry = per_book.entry(read.book).or_insert_with(|| (0, 0, FastSet::default()));
                entry.0 += read.seconds;
                entry.1 += read.words;
                if read.seconds > 0 {
                    entry.2.insert(read.day);
                }
            }
            all_days.sort_unstable();
            all_days.dedup();
            let streak = streak_sorted(&all_days, today);
            let books: Vec<BookStat> = per_book
                .into_iter()
                .filter_map(|(id, (seconds, words, days))| {
                    if seconds <= 0 {
                        return None;
                    }
                    let &book_idx = self.index.book_pos.get(&id)?;
                    let last_day = days.iter().copied().max();
                    Some(BookStat { book_idx, seconds, words, days: days.len(), last_day })
                })
                .collect();
            (all_days.len(), streak, books)
        };
        books.sort_unstable_by(|a, b| b.seconds.cmp(&a.seconds).then(a.book_idx.cmp(&b.book_idx)));
        let books = Rc::new(books);
        let finished = self.index.finished;
        let mut cache = self.stats_cache.borrow_mut();
        cache.data_rev = self.data_rev;
        cache.today = today;
        cache.total_seconds = total_seconds;
        cache.total_words = total_words;
        cache.total_days = total_days;
        cache.streak = streak;
        cache.today_seconds = today_seconds;
        cache.week_seconds = week_seconds;
        cache.finished = finished;
        cache.days_30 = days_30;
        cache.books = books.clone();
        cache.rev += 1;
        StatsView { total_seconds, total_words, total_days, streak, today_seconds, week_seconds, finished, days_30, books, rev: cache.rev }
    }

    pub fn size(&self) -> u64 {
        self.index.total_size
    }

    pub fn tilde(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) if !cfg!(windows) => format!("~/{}", rest.display()),
            _ => path.display().to_string(),
        }
    }

    pub fn take_in(&mut self, paths: &[PathBuf]) {
        let mut files = Vec::new();
        for path in paths {
            if path.is_dir() {
                files.extend(std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path()));
            } else {
                files.push(path.clone());
            }
        }
        let known = files.iter().filter(|f| book::format_of(f).is_some()).cloned().collect::<Vec<_>>();
        if known.is_empty() && !paths.is_empty() {
            self.notice = Some("Ribbon opens EPUB, MOBI, AZW3 and FB2 files.".into());
        }
        if self.incoming.is_empty() {
            self.incoming_total = 0;
        }
        self.incoming_total += known.len();
        self.incoming.extend(known);
    }

    pub fn take_in_next(&mut self) -> bool {
        let Some(path) = self.incoming.pop_front() else { return false };
        let shelf = match &self.nav {
            Nav::Shelf(shelf) => shelf.clone(),
            _ => String::new(),
        };
        if let Some(lib) = &self.lib
            && let Err(e) = lib.add(&path, &shelf, self.time())
        {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.notice = Some(format!("{name}: {e}"));
        }
        if self.incoming.is_empty() {
            self.refresh();
        }
        true
    }

    pub fn set_table(&mut self, table: bool) {
        self.table = table;
        if let Some(lib) = &self.lib {
            let _ = lib.db.set_setting("layout", if table { "table" } else { "covers" });
        }
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = ((zoom * 10.0).round() / 10.0).clamp(0.8, 1.3);
        if let Some(lib) = &self.lib {
            let _ = lib.db.set_setting("zoom", &self.zoom.to_string());
        }
    }

    pub fn sort_table(&mut self, by: SortBy) {
        let down = self.table_sort.is_some_and(|sort| sort.by == by && !sort.down);
        self.table_sort = Some(Sort { by, down });
    }

    pub fn go(&mut self, nav: Nav) {
        if matches!(nav, Nav::Shelf(_)) {
            self.shelf = None;
        }
        self.nav = nav;
        self.selected.clear();
        self.anchor = None;
    }

    pub fn fold(&mut self, section: &str) {
        if !self.folded.remove(section) {
            self.folded.insert(section.to_string());
        }
        if let Some(lib) = &self.lib {
            let _ = lib.db.set_setting("folded", &self.folded.iter().map(String::as_str).collect::<Vec<_>>().join("|"));
        }
    }

    pub fn tick_all(&mut self, on: bool) {
        self.selected = if on {
            let (indices, _) = self.shown_indices();
            indices.iter().map(|&i| self.data.books[i].id).collect()
        } else {
            BTreeSet::new()
        };
        self.anchor = None;
    }

    pub fn narrow(&mut self, shelf: Option<String>) {
        self.shelf = shelf;
        self.selected.clear();
        self.anchor = None;
    }

    pub fn tick(&mut self, id: BookId, range: bool) {
        if range && let Some(anchor) = self.anchor {
            let (indices, _) = self.shown_indices();
            let a = indices.iter().position(|&i| self.data.books[i].id == anchor);
            let b = indices.iter().position(|&i| self.data.books[i].id == id);
            if let (Some(a), Some(b)) = (a, b) {
                for &i in &indices[a.min(b)..=a.max(b)] {
                    self.selected.insert(self.data.books[i].id);
                }
                self.anchor = Some(id);
                return;
            }
        }
        if !self.selected.remove(&id) {
            self.selected.insert(id);
        }
        self.anchor = Some(id);
    }
}

fn spawn_cover_workers(db_path: PathBuf) -> Sender<(BookId, Cover)> {
    let (tx, rx) = std::sync::mpsc::channel::<(BookId, Cover)>();
    let rx = Arc::new(Mutex::new(rx));
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 4);
    for _ in 0..workers {
        let (rx, db_path) = (rx.clone(), db_path.clone());
        std::thread::spawn(move || {
            let Ok(conn) = Db::open_read_only(&db_path) else { return };
            loop {
                let job = {
                    let Ok(guard) = rx.lock() else { return };
                    guard.recv().ok()
                };
                let Some((id, cover)) = job else { return };
                let bytes: Option<Vec<u8>> = conn
                    .prepare_cached("SELECT cover FROM books WHERE id = ?1")
                    .ok()
                    .and_then(|mut s| s.query_row([id], |r| r.get(0)).ok())
                    .flatten();
                let Some(bytes) = bytes else { continue };
                let _ = cover.decode(&bytes);
            }
        });
    }
    tx
}

fn streak_sorted(days: &[i32], today: i32) -> usize {
    let start = match days.binary_search(&today) {
        Ok(i) => i,
        Err(_) => match today.checked_sub(1).and_then(|y| days.binary_search(&y).ok()) {
            Some(i) => i,
            None => return 0,
        },
    };
    let mut streak = 1usize;
    let mut i = start;
    while i > 0 && days[i].checked_sub(1) == Some(days[i - 1]) {
        streak += 1;
        i -= 1;
    }
    streak
}

pub(crate) fn cmp_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab == bb {
        return std::cmp::Ordering::Equal;
    }
    let n = ab.len().min(bb.len());
    let mut i = 0;
    while i < n {
        let (x, y) = (ab[i], bb[i]);
        if x >= 0x80 || y >= 0x80 {
            let (ta, tb) = (&a[i..], &b[i..]);
            if (find_byte(ta.as_bytes(), 0xCE).is_some() && ta.contains('Σ'))
                || (find_byte(tb.as_bytes(), 0xCE).is_some() && tb.contains('Σ'))
            {
                return ta.to_lowercase().cmp(&tb.to_lowercase());
            }
            return ta.chars().flat_map(char::to_lowercase).cmp(tb.chars().flat_map(char::to_lowercase));
        }
        let ord = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
        i += 1;
    }
    ab.len().cmp(&bb.len())
}

fn cmp_tags(a: &[String], b: &[String]) -> std::cmp::Ordering {
    for (x, y) in a.iter().zip(b.iter()) {
        let ord = cmp_ignore_case(x, y);
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

fn compare(a: &BookRow, b: &BookRow, by: SortBy) -> std::cmp::Ordering {
    match by {
        SortBy::Opened => a.opened.cmp(&b.opened).then(a.added.cmp(&b.added)).then(b.id.cmp(&a.id)),
        SortBy::Added => a.added.cmp(&b.added).then(b.id.cmp(&a.id)),
        SortBy::Title => cmp_ignore_case(&a.title, &b.title),
        SortBy::Author => cmp_ignore_case(&a.author, &b.author),
        SortBy::Series => cmp_ignore_case(&a.series, &b.series).then(a.series_index.total_cmp(&b.series_index)),
        SortBy::Tags => cmp_tags(&a.tags, &b.tags),
        SortBy::Rating => a.rating.cmp(&b.rating),
        SortBy::Format => a.format.cmp(&b.format),
        SortBy::Words => a.words.cmp(&b.words),
        SortBy::Column(id) => cmp_ignore_case(a.custom.get(&id).map_or("", String::as_str), b.custom.get(&id).map_or("", String::as_str)),
    }
}

impl Cover {
    fn decode(&self, bytes: &[u8]) -> Option<()> {
        let image = image::load_from_memory(bytes).ok()?;
        let image = match self.size {
            Some((w, h)) if w < image.width() && h < image.height() => shrink(&image.into_rgb8(), w, h),
            _ => image.into_rgba8(),
        };
        self.pixels.set(image.width(), image.height(), image.into_raw());
        Some(())
    }
}

/// Crops a cover to its frame and mixes the four nearest pixels, as the GPU does when it draws the full picture there.
/// The filters of the image crate change the picture and take several times as long.
fn shrink(image: &RgbImage, w: u32, h: u32) -> RgbaImage {
    const ONE: u32 = 256;
    let scale = (w as f32 / image.width() as f32).max(h as f32 / image.height() as f32);
    let nearest = |from: u32, to: u32| {
        let start = ((1.0 - to as f32 / (from as f32 * scale)) * 0.5 * from as f32).round();
        (0..to).map(move |i| {
            let at = start + (i as f32 + 0.5) / scale - 0.5;
            let first = (at as u32).min(from - 2);
            (first as usize, ((at - first as f32) * ONE as f32).round() as u32)
        })
    };
    let mix = |a: u32, b: u32, share: u32| a * (ONE - share) + b * share;
    let columns: Vec<(usize, u32)> = nearest(image.width(), w).collect();
    let line = image.width() as usize * 3;
    let mut row = vec![0u16; line];
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for (y, down) in nearest(image.height(), h) {
        let (upper, lower) = image.as_raw()[y * line..][..line * 2].split_at(line);
        for ((mixed, &a), &b) in row.iter_mut().zip(upper).zip(lower) {
            *mixed = mix(a.into(), b.into(), down) as u16;
        }
        for &(x, across) in &columns {
            let near = &row[x * 3..][..6];
            let pixel = |c: usize| ((mix(near[c].into(), near[c + 3].into(), across) + ONE * ONE / 2) / (ONE * ONE)) as u8;
            rgba.extend_from_slice(&[pixel(0), pixel(1), pixel(2), u8::MAX]);
        }
    }
    RgbaImage::from_raw(w, h, rgba).expect("four bytes for each pixel")
}

pub fn decode(bytes: &[u8]) -> Option<Pixels> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let pixels = Pixels::new();
    pixels.set(image.width(), image.height(), image.into_raw());
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_cover_goes_at_each_size() {
        let mut cache = CoverCache::default();
        for (h, scale) in [(30.0, 2.0), (234.0, 1.0), (234.0, 2.0)] {
            let frame = (h / 1.5, h);
            cache.insert(1, Cover { frame, size: Some(((frame.0 * scale) as u32, (h * scale) as u32)), pixels: Pixels::new() });
        }
        let sizes: Vec<_> = cache.map[&1].iter().filter_map(|cover| cover.size).collect();
        assert_eq!((sizes, cache.order.len()), (vec![(40, 60), (312, 468)], 1));
        cache.insert(2, Cover { frame: (20.0, 30.0), size: Some((40, 60)), pixels: Pixels::new() });
        cache.insert(2, Cover { frame: (156.0, 234.0), size: None, pixels: Pixels::new() });
        assert_eq!(cache.map[&2].len(), 1);
        cache.remove(1);
        assert!(!cache.map.contains_key(&1) && cache.order == [2]);
    }

    #[test]
    fn a_small_cover_shows_the_middle_of_the_picture() {
        for (width, height) in [(455, 720), (480, 720), (1440, 720), (41, 720), (313, 469)] {
            let picture = RgbImage::from_fn(width, height, |x, y| image::Rgb([(x * 255 / (width - 1)) as u8, (y * 255 / (height - 1)) as u8, 0]));
            for (w, h) in [(312, 468), (40, 60), (1, 1)] {
                if w < width && h < height {
                    let small = shrink(&picture, w, h);
                    let (first, last) = (small.get_pixel(0, 0), small.get_pixel(w - 1, h - 1));
                    for c in 0..2 {
                        assert!((u32::from(first[c]) + u32::from(last[c])).abs_diff(255) <= 3, "{width}x{height} at {w}x{h}: {first:?} {last:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn case_insensitive_sort_order_matches_to_lowercase() {
        let samples = ["", "alpha", "Alpha", "ALPHA", "Author 1 Brontë", "Author 1 BRONTË", "Author 2 Brontë", "Book — Vol ’1", "Book — Vol ’2", "ΟΔΥΣΣΕΥΣ", "οδυσσευς", "über", "Über"];
        for a in samples {
            for b in samples {
                assert_eq!(cmp_ignore_case(a, b), a.to_lowercase().cmp(&b.to_lowercase()), "{a:?} vs {b:?}");
            }
        }
    }
}
