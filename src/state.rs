//! What the app knows while it runs, and the actions that change it.

use crate::book::{self, html::find_byte};
use crate::fetch::Fetch;
use crate::find::Find;
use crate::hash::{FastMap, FastSet};
use crate::library::Library;
use crate::library::backup;
use crate::library::db::{BookId, BookRow, Db, Highlight, Named, Read, Status};
use crate::library::search::{Context, Query, contains_ci};
use crate::reader::Reader;
use rune::{Pixels, TextEdit, Waker};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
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
    /// The sheet of control states, which only a scene opens.
    States,
}

/// The row of the sidebar that is open.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Nav {
    All,
    Reading,
    Want,
    Finished,
    Highlights,
    Stats,
    /// A shelf by the name of its folder. The empty name is the books on no shelf.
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

/// A question the window asks before it goes on.
pub enum Sheet {
    Remove(Vec<BookId>),
    /// The reading statistics of one book.
    Stats(BookId),
    /// Why the backup failed, with a way to try it again.
    BackupFailed(String),
    Edit(Box<EditForm>),
    /// Asks for a name: of a new shelf (with the books to put on it), a saved search or a column.
    Name(Naming, TextEdit),
}

#[derive(Clone, PartialEq)]
pub enum Naming {
    Shelf(Vec<BookId>),
    Search,
    Column,
    /// The repository on GitHub to make for the backup.
    Backup,
    /// The repository on GitHub to fetch a library from: all of it, or only its books.
    Restore { books_only: bool },
}

/// Where the backup of the library stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Backup {
    Off,
    /// GitHub has every change, since this time where the app saw it go.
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
    /// None leaves each book's rating as it is.
    pub rating: Option<u8>,
    pub status: Option<Status>,
    pub columns: Vec<(i64, String, TextEdit)>,
}

/// Everything read from the library, kept until something changes it.
#[derive(Default)]
pub struct Data {
    pub books: Vec<BookRow>,
    pub shelves: Vec<String>,
    pub searches: Vec<Named>,
    pub columns: Vec<Named>,
    pub highlights: Vec<Highlight>,
    /// The time and the words read, by book and day.
    pub reading: Vec<Read>,
}

/// Precomputed sidebar counts and lookup tables, rebuilt only when `data` changes.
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

/// Decoded covers kept in memory, capped so large libraries stay light on RAM.
#[derive(Default)]
struct CoverCache {
    map: FastMap<BookId, Pixels>,
    order: VecDeque<BookId>,
    worker: Option<Sender<(BookId, Pixels)>>,
}

impl CoverCache {
    fn insert(&mut self, id: BookId, pixels: Pixels) {
        if self.map.insert(id, pixels).is_some() {
            self.order.retain(|&k| k != id);
        }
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
    /// Position in `indices` and index in `data.books` of the "Continue reading" hero book.
    hero: Option<(usize, usize)>,
    rev: u64,
}

pub struct HighlightsView {
    pub total_highlights: usize,
    pub total_notes: usize,
    /// `(book_index, highlight_indices)` sorted newest highlight first.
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

pub struct App {
    pub now: i64,
    pub screen: Screen,
    pub home: PathBuf,
    /// Where the first-run screen offers to make the library.
    pub location: PathBuf,
    pub lib: Option<Library>,
    pub data: Data,
    pub data_rev: u64,
    pub index: Index,
    pub nav: Nav,
    /// The size of everything in the window, as a browser's page zoom: 1 is the design's size.
    pub zoom: f32,
    pub table: bool,
    pub grid_sort: Sort,
    /// The column that the table is sorted by, once one is chosen.
    pub table_sort: Option<Sort>,
    pub search: TextEdit,
    pub highlight_search: TextEdit,
    /// The shelf the books on screen are narrowed to, with the empty name for the books on none.
    pub shelf: Option<String>,
    pub selected: BTreeSet<BookId>,
    /// The book last ticked, where a Shift-click's range starts.
    pub anchor: Option<BookId>,
    /// The day under the pointer in a chart of reading, which the chart then spells out.
    pub pointed: Option<i32>,
    /// The sections of the sidebar that are folded away, by their titles.
    pub folded: BTreeSet<String>,
    covers: RefCell<CoverCache>,
    shown_cache: RefCell<ShownCache>,
    highlights_cache: RefCell<HighlightsCache>,
    stats_cache: RefCell<StatsCache>,
    /// Width of the covers grid container, updated on layout so virtual rows match flex-wrap.
    pub covers_width: Cell<f32>,
    pub hover: Option<&'static str>,
    pub sheet: Option<Sheet>,
    pub reader: Option<Reader>,
    pub fetch: Option<Fetch>,
    pub find: Option<Find>,
    /// Books waiting to be copied in, and how many there were when the copying began.
    pub incoming: VecDeque<PathBuf>,
    pub incoming_total: usize,
    pub notice: Option<String>,
    backup: Arc<Mutex<Backup>>,
    /// The thread that keeps the backup is running.
    keeping: Arc<AtomicBool>,
    /// Wakes that thread before its half minute is over.
    ask_backup: Option<std::sync::mpsc::Sender<()>>,
    /// The state of the backup that the window last drew.
    backup_seen: Backup,
    /// A library on its way from GitHub: its folder, or why it did not come.
    restoring: Option<Receiver<Result<PathBuf, String>>>,
    pub waker: Option<Waker>,
    /// A scene for a snapshot: nothing is written outside the scratch folder and nothing is fetched.
    pub demo: bool,
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn config_file() -> Option<PathBuf> {
    Some(rune::dirs::AppDirs::new("Ribbon")?.config().join("config.json"))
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
            table_sort: None,
            search: TextEdit::new(""),
            highlight_search: TextEdit::new(""),
            shelf: None,
            selected: BTreeSet::new(),
            anchor: None,
            pointed: None,
            folded: BTreeSet::new(),
            covers: RefCell::new(CoverCache::default()),
            shown_cache: RefCell::new(ShownCache::default()),
            highlights_cache: RefCell::new(HighlightsCache::default()),
            stats_cache: RefCell::new(StatsCache::default()),
            covers_width: Cell::new(1096.0),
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
            waker: None,
            demo: false,
        }
    }

    /// The app as it starts: in the library the last run used, or at the first-run screen.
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
        // A folder that came from a backup has the records but no database yet.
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
                self.screen = Screen::Library;
                self.refresh();
                self.resume_backup();
            }
            Err(e) => self.notice = Some(e),
        }
    }

    /// Makes the library folder the first-run screen names, and remembers it for next time.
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

    /// Starts to keep the backup of a library that has one. The app wakes for the news of
    /// it, so this waits for the waker that the window gives.
    pub fn resume_backup(&mut self) {
        if self.waker.is_some() && self.lib.as_ref().is_some_and(|lib| backup::is_on(&lib.root)) {
            self.keep_backup(None);
        }
    }

    /// Keeps the backup from one thread: it saves the library when a day went by since the
    /// last backup, and when it is asked to. With `create`, it first makes the repository of
    /// that name on GitHub and sends the library there.
    pub fn keep_backup(&mut self, create: Option<String>) {
        /// How often the thread looks whether a day went by.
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
            // The first look is at once, for a library that was not open for a day or more.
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
                        // With no repository on GitHub there is nothing to try again by itself.
                        if !backup::is_on(&root) {
                            keeping.store(false, Ordering::Relaxed);
                            return;
                        }
                    }
                }
            }
        });
    }

    /// Asks the thread for a backup now. False when the library has no repository on GitHub
    /// to send it to.
    pub fn back_up_soon(&mut self) -> bool {
        if let Some(ask) = &self.ask_backup {
            let _ = ask.send(());
        }
        self.resume_backup();
        self.lib.as_ref().is_some_and(|lib| backup::is_on(&lib.root))
    }

    /// Whether the backup stands otherwise than when this was last asked.
    pub fn backup_news(&mut self) -> bool {
        let now = self.backup();
        let news = now != self.backup_seen;
        self.backup_seen = now;
        news
    }

    /// Fetches a backup from GitHub into the place where the library goes, on a thread. With
    /// `books_only`, what its reader did with the books stays behind.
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

    /// Opens the library that a restore fetched, once it is here. True when there was news.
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

    /// Reads the library again after a change.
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

    /// Drops a book's decoded cover from memory (after removal or metadata update).
    pub fn drop_cover(&self, id: BookId) {
        self.covers.borrow_mut().remove(id);
    }

    /// A book's cover pixels, decoded lazily on demand (on background workers in a window,
    /// or synchronously in headless snapshots).
    pub fn cover(&self, book: &BookRow) -> Option<Pixels> {
        if !book.has_cover {
            return None;
        }
        let mut cache = self.covers.borrow_mut();
        if let Some(pixels) = cache.map.get(&book.id) {
            return Some(pixels.clone());
        }
        let lib = self.lib.as_ref()?;
        if self.waker.is_some() {
            let pixels = Pixels::new();
            let sender = cache.worker.get_or_insert_with(|| spawn_cover_workers(lib.root.join(crate::library::DB_NAME)));
            let _ = sender.send((book.id, pixels.clone()));
            cache.insert(book.id, pixels.clone());
            return Some(pixels);
        }
        let pixels = lib.db.cover(book.id).ok().flatten().as_deref().and_then(decode)?;
        cache.insert(book.id, pixels.clone());
        Some(pixels)
    }

    pub fn book(&self, id: BookId) -> Option<&BookRow> {
        let &i = self.index.book_pos.get(&id)?;
        self.data.books.get(i)
    }

    /// The time in seconds since 1970. A scene's clock stands still.
    pub fn time(&self) -> i64 {
        if self.demo { self.now } else { now() }
    }

    /// The count shown beside a sidebar row, in O(1).
    pub fn nav_count(&self, nav: &Nav) -> usize {
        match nav {
            Nav::All | Nav::Stats => self.data.books.len(),
            Nav::Reading => self.index.reading,
            Nav::Want => self.index.want,
            Nav::Finished => self.index.finished,
            Nav::Highlights => self.data.highlights.len(),
            Nav::Shelf(shelf) => self.index.by_shelf.get(shelf.as_str()).copied().unwrap_or(0),
            Nav::Series(series) => self.index.series.binary_search_by(|(s, _)| s.as_str().cmp(series.as_str())).map_or(0, |i| self.index.series[i].1),
            Nav::Search(id) => self.index.by_search.get(id).copied().unwrap_or(0),
        }
    }

    /// The order of the books on screen. The table keeps the order of its page until a press
    /// on the name of a column: the book read last is first in "Reading now", and the book
    /// added last is first in the other pages.
    fn sort(&self) -> Sort {
        if !self.table {
            return self.grid_sort;
        }
        let by = if self.nav == Nav::Reading { SortBy::Opened } else { SortBy::Added };
        self.table_sort.unwrap_or(Sort { by, down: true })
    }

    /// Cached sorted indices of the books on screen, plus a version number that bumps whenever
    /// the list changes.
    pub fn shown_indices(&self) -> (Rc<Vec<usize>>, u64) {
        let (indices, rev, _) = self.shown_with_hero();
        (indices, rev)
    }

    /// Cached sorted indices, version number, and "Continue reading" hero `(pos_in_shown, book_idx)`.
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
                    Nav::All | Nav::Highlights | Nav::Stats => true,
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
                b.status == Status::Reading && b.opened > 0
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

    /// Filtered and grouped highlights for the Highlights screen, cached until the search or library changes.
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

    /// Precomputed statistics for the Statistics page, cached until the library or calendar day changes.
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
            // (seconds, words, distinct_days, last_day)
            let mut per_book: FastMap<BookId, (i64, i64, usize, i32)> = FastMap::default();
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
                let entry = per_book.entry(read.book).or_insert((0, 0, 0, i32::MIN));
                entry.0 += read.seconds;
                entry.1 += read.words;
                if read.seconds > 0 && (entry.2 == 0 || read.day != entry.3) {
                    entry.2 += 1;
                    entry.3 = read.day;
                }
            }
            let streak = streak_sorted(&all_days, today);
            let books: Vec<BookStat> = per_book
                .into_iter()
                .filter_map(|(id, (seconds, words, days, last_day))| {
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

    /// A path as a person writes it: `~/Books/Ribbon`.
    pub fn tilde(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        }
    }

    /// Lines books up to be copied in. A folder gives the books inside it.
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

    /// Copies one waiting book in. True when there was one.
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

    /// Sets the zoom in steps of 10%, from 80% to 130%, and remembers it. More zoom clips the
    /// columns of the library in a window of the default size.
    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = ((zoom * 10.0).round() / 10.0).clamp(0.8, 1.3);
        if let Some(lib) = &self.lib {
            let _ = lib.db.set_setting("zoom", &self.zoom.to_string());
        }
    }

    /// A press on the name of a column sorts the table by it, and a second press turns the order.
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

    /// Folds a section of the sidebar away, or opens it again, and remembers which are folded.
    pub fn fold(&mut self, section: &str) {
        if !self.folded.remove(section) {
            self.folded.insert(section.to_string());
        }
        if let Some(lib) = &self.lib {
            let _ = lib.db.set_setting("folded", &self.folded.iter().map(String::as_str).collect::<Vec<_>>().join("|"));
        }
    }

    /// Ticks every book on screen, or takes every tick off.
    pub fn tick_all(&mut self, on: bool) {
        self.selected = if on {
            let (indices, _) = self.shown_indices();
            indices.iter().map(|&i| self.data.books[i].id).collect()
        } else {
            BTreeSet::new()
        };
        self.anchor = None;
    }

    /// Narrows the books on screen to one shelf, or to all of them for `None`.
    pub fn narrow(&mut self, shelf: Option<String>) {
        self.shelf = shelf;
        self.selected.clear();
        self.anchor = None;
    }

    /// Ticks a book or takes its tick off. With `range`, as a Shift-click asks, every book
    /// from the last one ticked to this one is ticked.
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

fn spawn_cover_workers(db_path: PathBuf) -> Sender<(BookId, Pixels)> {
    let (tx, rx) = std::sync::mpsc::channel::<(BookId, Pixels)>();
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
                let Some((id, target)) = job else { return };
                let bytes: Option<Vec<u8>> = conn
                    .prepare_cached("SELECT cover FROM books WHERE id = ?1")
                    .ok()
                    .and_then(|mut s| s.query_row([id], |r| r.get(0)).ok())
                    .flatten();
                let Some(bytes) = bytes else { continue };
                let Ok(img) = image::load_from_memory(&bytes) else { continue };
                let rgba = img.to_rgba8();
                target.set(rgba.width(), rgba.height(), rgba.into_raw());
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

/// Zero-allocation case-insensitive comparison across ASCII and Unicode strings.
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

/// A stored cover as pixels the window can draw.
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
    fn case_insensitive_sort_order_matches_to_lowercase() {
        let samples = ["", "alpha", "Alpha", "ALPHA", "Author 1 Brontë", "Author 1 BRONTË", "Author 2 Brontë", "Book — Vol ’1", "Book — Vol ’2", "ΟΔΥΣΣΕΥΣ", "οδυσσευς", "über", "Über"];
        for a in samples {
            for b in samples {
                assert_eq!(cmp_ignore_case(a, b), a.to_lowercase().cmp(&b.to_lowercase()), "{a:?} vs {b:?}");
            }
        }
    }
}
