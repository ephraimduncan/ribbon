use crate::book::{self, html::find_byte};
use crate::fetch::Fetch;
use crate::find::Find;
use crate::hash::{FastMap, FastSet};
use crate::library::Library;
use crate::library::backup;
use crate::library::db::{BookId, BookRow, Db, Highlight, Named, Read, Status};
use crate::library::search::{Context, Query, column_name, contains_ci, fold};
use crate::library::text::{self, Indexer, Listed, Progress};
use crate::reader::Reader;
use crate::text_search::TextSearch;
use crate::views::Pace;
use image::{RgbImage, RgbaImage};
use rune::{Pixels, TextEdit, Tx, Waker};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::hash::Hasher;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Screen {
    FirstRun,
    Library,
    Reader,
    States,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
    Time,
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
    pub unread: bool,
}

#[derive(Default)]
pub struct Index {
    pub at: i64,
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
    pub pace: Pace,
}

#[derive(Clone, Debug, Default)]
pub struct Cover {
    /// In points.
    frame: (f32, f32),
    /// The frame in device pixels, or none for the full picture.
    size: Option<(u32, u32)>,
    pub pixels: Pixels,
    pub failed: Arc<AtomicBool>,
}

impl Cover {
    pub fn decode(&self, bytes: &[u8]) -> Option<()> {
        let image = image::load_from_memory(bytes).ok()?;
        let image = match self.size {
            Some((w, h)) if w < image.width() && h < image.height() => shrink(&image.into_rgb8(), w, h),
            _ => image.into_rgba8(),
        };
        self.pixels.set(image.width(), image.height(), image.into_raw());
        Some(())
    }
}

#[derive(Default)]
struct CoverCache {
    map: FastMap<BookId, Vec<Cover>>,
    order: VecDeque<BookId>,
    worker: Option<Sender<(BookId, Cover)>>,
    failures: Arc<AtomicBool>,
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

/// The folder of a library that is ready to open, with a message about it, or why there is none.
type Prepared = Result<(PathBuf, Option<String>), String>;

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
    pub page_width: Cell<f32>,
    /// Device pixels per point, with the zoom.
    pub scale: Cell<f32>,
    pub hover: Option<&'static str>,
    pub sheet: Option<Sheet>,
    pub reader: Option<Reader>,
    pub fetch: Option<Fetch>,
    pub find: Option<Find>,
    /// The books to add, each with the shelf that was open when the user gave it.
    pub incoming: VecDeque<(PathBuf, String)>,
    pub incoming_total: usize,
    /// The books that came in since the queue was empty.
    pub added: Vec<BookId>,
    /// What Ribbon did not add since the queue was empty, each with the reason.
    missed: Vec<(String, String)>,
    /// If `missed` has files that are not in the message yet.
    untold: bool,
    /// The files in the library folder that are not books of the library, with their sizes: the new ones, and those that Ribbon cannot read.
    strays: FastMap<PathBuf, u64>,
    /// When the timer of `keep_time` ends.
    wake: i64,
    pub notice: Option<String>,
    backup: Arc<Mutex<Backup>>,
    /// The files that are too large for the backup.
    left_out: Arc<Mutex<Vec<String>>>,
    keeping: Arc<AtomicBool>,
    ask_backup: Option<std::sync::mpsc::Sender<()>>,
    backup_seen: Backup,
    restoring: Option<Receiver<Prepared>>,
    /// The folder of a restore that stopped before it was complete.
    half: Option<PathBuf>,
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

/// The folder of a restore is in the config until all of its files are there, so that the next start can tell the user about a restore that stopped.
const RESTORING: &str = "restoring";

fn keep_restoring(config: &Path, root: Option<&Path>) -> Option<()> {
    let mut saved: serde_json::Map<String, serde_json::Value> = match std::fs::read(config) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
        saved => serde_json::from_slice(&saved.ok()?).ok()?,
    };
    match root {
        Some(root) => saved.insert(RESTORING.into(), serde_json::json!(root)),
        None => saved.remove(RESTORING),
    };
    if saved.is_empty() {
        return std::fs::remove_file(config).ok();
    }
    std::fs::create_dir_all(config.parent()?).ok()?;
    std::fs::write(config, serde_json::Value::from(saved).to_string()).ok()
}

/// The full-text index of a library is in the cache folder, not in the library, so that the backup and file sync do not carry it.
fn index_file(root: &Path) -> Option<PathBuf> {
    let mut hasher = crate::hash::FastHasher::default();
    hasher.write(root.as_os_str().as_encoded_bytes());
    Some(rune::dirs::AppDirs::new("Ribbon")?.cache().join("search").join(text::file_name(hasher.finish())))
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
            page_width: Cell::new(1096.0),
            scale: Cell::new(1.0),
            hover: None,
            sheet: None,
            reader: None,
            fetch: None,
            find: None,
            incoming: VecDeque::new(),
            incoming_total: 0,
            added: Vec::new(),
            missed: Vec::new(),
            untold: false,
            strays: FastMap::default(),
            wake: 0,
            notice: None,
            backup: Arc::new(Mutex::new(Backup::Off)),
            left_out: Arc::default(),
            keeping: Arc::new(AtomicBool::new(false)),
            ask_backup: None,
            backup_seen: Backup::Off,
            restoring: None,
            half: None,
            indexer: None,
            text: None,
            waker: None,
            demo: false,
        }
    }

    pub fn launch() -> App {
        let home = rune::dirs::home().unwrap_or_else(|| PathBuf::from("."));
        let mut app = App::blank(home);
        if let Some(config) = config_file() {
            app.open_saved(&config);
        }
        app
    }

    fn open_saved(&mut self, config: &Path) {
        let saved = match std::fs::read(config) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            saved => saved.ok(),
        };
        let saved = saved.and_then(|s| serde_json::from_slice::<serde_json::Value>(&s).ok()).unwrap_or_default();
        let folder = |key: &str| saved[key].as_str().map(PathBuf::from);
        let restoring = folder(RESTORING);
        if restoring.is_none() || folder("library").is_some() {
            self.open_last(folder("library"), config);
        }
        self.half = restoring.filter(|root| root.exists());
        if let Some(half) = &self.half {
            if self.lib.is_none() {
                self.location = half.clone();
            }
            let stopped = self.half_restored(half);
            self.notice = Some(self.notice.take().map_or(stopped.clone(), |notice| format!("{notice} {stopped}")));
        }
    }

    fn half_restored(&self, root: &Path) -> String {
        format!("Ribbon stopped before it had all of the files of {}. Delete that folder, then start the restore or the import again.", self.tilde(root))
    }

    /// The folder of a restore that stopped opens as a library with no books, or with only some of them.
    fn is_half_restored(&mut self) -> bool {
        self.half.take_if(|half| !half.exists());
        let half = self.half.as_ref() == Some(&self.location);
        if half {
            self.notice = Some(self.half_restored(&self.location));
        }
        half
    }

    fn open_last(&mut self, root: Option<PathBuf>, config: &Path) {
        let Some(root) = root else {
            self.notice = Some(format!("Ribbon could not read {}, so it does not know where your library is. Choose the folder of your library.", self.tilde(config)));
            return;
        };
        if root.join(crate::library::DB_NAME).exists() {
            self.open_library(&root);
        } else {
            self.notice = Some(format!("Ribbon cannot find the library at {}. Connect its disk and start Ribbon again, or choose the folder where the library is now.", self.tilde(&root)));
        }
        self.location = root;
    }

    /// A folder that has a library already is the location. In each other folder, the library gets a folder of its own.
    pub fn choose_location(&mut self, folder: PathBuf) {
        let library = folder.join(crate::library::DB_NAME).exists() || folder.join(backup::RECORDS).exists();
        self.location = if library { folder } else { folder.join("Ribbon") };
    }

    pub fn open_library(&mut self, root: &Path) {
        self.notice = None;
        match Library::open(root) {
            Ok(lib) => {
                self.notice = read_folder(&lib, self.time());
                self.strays = lib.follow().map(|found| sizes(found.new)).unwrap_or_default();
                self.table = lib.db.setting("layout").as_deref() == Some("table");
                if let Some(zoom) = lib.db.setting("zoom").and_then(|zoom| zoom.parse::<f32>().ok()).filter(|z| z.is_finite()) {
                    self.zoom = zoom.clamp(0.8, 1.3);
                }
                self.folded = lib.db.setting("folded").unwrap_or_default().split('|').filter(|title| !title.is_empty()).map(String::from).collect();
                self.lib = Some(lib);
                self.ask_backup = None;
                self.keeping = Arc::new(AtomicBool::new(false));
                self.backup = Arc::new(Mutex::new(Backup::Off));
                self.left_out = Arc::default();
                self.backup_seen = Backup::Off;
                self.covers.borrow_mut().worker = None;
                self.covers.borrow_mut().map.clear();
                self.covers.borrow_mut().order.clear();
                self.indexer = None;
                self.text = None;
                self.screen = Screen::Library;
                self.data = Data::default();
                self.refresh();
                self.resume_backup();
            }
            Err(e) => self.notice = Some(e),
        }
    }

    pub fn create_library(&mut self) {
        if self.is_restoring() || self.is_half_restored() {
            return;
        }
        if self.location.exists() && !self.location.join(crate::library::DB_NAME).exists() {
            return self.prepare(format!("Reading the books in {}…", self.tilde(&self.location)), |_| Ok(()));
        }
        self.open_location();
    }

    fn open_location(&mut self) {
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

    pub fn left_out(&self) -> Vec<String> {
        self.left_out.lock().map_or(Vec::new(), |files| files.clone())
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
        let (state, left_out, keeping, waker) = (self.backup.clone(), self.left_out.clone(), self.keeping.clone(), self.waker.clone());
        std::thread::spawn(move || {
            let tell = |next: Backup| {
                if matches!(next, Backup::Saved(_))
                    && let Ok(mut left_out) = left_out.lock()
                {
                    *left_out = backup::left_out(&root);
                }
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
            let mut failed = false;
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
                if !asked_for && !due && !failed {
                    continue;
                }
                tell(Backup::Saving);
                let saved = Library::reopen(&root).and_then(|lib| match create.take() {
                    Some(name) => backup::start(&lib, &name, now()),
                    None => backup::save(&lib, now()),
                });
                failed = saved.is_err();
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

    pub fn is_restoring(&self) -> bool {
        self.restoring.is_some()
    }

    pub fn restore(&mut self, repository: String, books_only: bool) {
        if self.is_restoring() || self.is_half_restored() {
            return;
        }
        // Git refuses such a folder, and the message about a restore that stopped must never tell the user to delete one.
        if std::fs::read_dir(&self.location).is_ok_and(|mut files| files.next().is_some()) {
            self.notice = Some(format!("{} has files in it already. Choose a different folder, then try again.", self.tilde(&self.location)));
            return;
        }
        if !self.demo {
            config_file().and_then(|config| keep_restoring(&config, Some(&self.location)));
        }
        self.prepare(format!("Fetching {repository} from GitHub…"), move |into| backup::restore(&repository, into, books_only));
    }

    /// Reads the books of the location on a thread, because many new books take seconds. The library opens when the thread stops.
    fn prepare(&mut self, notice: String, fetch: impl FnOnce(&Path) -> Result<(), String> + Send + 'static) {
        let (send, done) = std::sync::mpsc::channel();
        let (into, waker, now) = (self.location.clone(), self.waker.clone(), self.time());
        self.notice = Some(notice);
        self.restoring = Some(done);
        std::thread::spawn(move || {
            let read = fetch(&into).and_then(|()| Library::open(&into)).map(|lib| read_folder(&lib, now));
            let _ = send.send(read.map(|notice| (into, notice)));
            if let Some(wake) = waker {
                wake();
            }
        });
    }

    pub fn finish_restore(&mut self) -> bool {
        let Some(done) = &self.restoring else { return false };
        let fetched = match done.try_recv() {
            Ok(fetched) => fetched,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("Ribbon could not get the library ready. Try again.".into()),
        };
        self.restoring = None;
        match fetched {
            Ok((root, notice)) => {
                self.location = root;
                self.open_location();
                self.notice = self.notice.take().or(notice);
            }
            Err(e) => {
                self.notice = Some(e);
                if !self.demo {
                    config_file().and_then(|config| keep_restoring(&config, None));
                }
            }
        }
        true
    }

    pub fn refresh(&mut self) {
        let Some(lib) = &self.lib else { return };
        let (db, data, notice) = (&lib.db, &mut self.data, &mut self.notice);
        reload(&mut data.reading, db.reading(), "reading statistics", notice);
        reload(&mut data.highlights, db.highlights(None), "highlights", notice);
        reload(&mut data.columns, db.columns(), "columns", notice);
        reload(&mut data.searches, db.searches(), "saved searches", notice);
        data.unread = !reload(&mut data.books, db.books(), "books", notice);
        data.shelves = lib.shelves();
        self.data_rev += 1;
        self.rebuild_index();
        self.selected.retain(|id| self.index.book_pos.contains_key(id));
        self.leave_what_is_gone();
        self.keep_text_index();
    }

    /// A page or a filter with no row in the sidebar would hide books with no sign of it.
    fn leave_what_is_gone(&mut self) {
        let shelves = &self.data.shelves;
        let gone = |shelf: &String| if shelf.is_empty() { shelves.is_empty() } else { !shelves.contains(shelf) };
        if self.shelf.as_ref().is_some_and(gone) {
            self.shelf = None;
        }
        if let Some(text) = &mut self.text
            && text.shelf.as_ref().is_some_and(gone)
        {
            text.shelf = None;
        }
        let left = match &self.nav {
            Nav::Shelf(shelf) => gone(shelf),
            Nav::Series(_) => self.nav_count(&self.nav) == 0,
            _ => false,
        };
        if left {
            self.go(Nav::All);
        }
    }

    /// Takes in what changed in the library folder outside Ribbon.
    pub fn look_again(&mut self) {
        let Some(lib) = &self.lib else { return };
        let found = match lib.is_there().and_then(|()| lib.follow()) {
            Ok(found) => found,
            Err(e) => return self.notice = Some(e),
        };
        let changed = found.moved || lib.shelves() != self.data.shelves;
        let strays = sizes(found.new);
        let mut new: Vec<PathBuf> = strays.iter().filter(|(file, size)| self.strays.get(*file) != Some(size)).map(|(file, _)| file.clone()).collect();
        new.sort();
        self.strays = strays;
        if changed {
            self.refresh();
        }
        self.take_in(&new);
    }

    /// Counts the books again when one of them gets too old for an `added:` search.
    pub fn keep_time(&mut self, tx: &mut Tx) -> bool {
        let searches = self.data.searches.iter().map(|saved| saved.query.as_str()).chain([self.search.text.as_str()]);
        let Some(next) = searches.filter_map(|query| Query::parse(query, &self.index.columns).changes_at(&self.data.books, self.index.at)).min() else { return false };
        let now = self.time();
        if next > now {
            // The timer stops while the computer sleeps, so it is an hour at most. A new timer for each frame would wake the window for each frame of the last hour.
            let due = next.min(now + 3600);
            if self.wake <= now || self.wake > due {
                self.wake = due;
                tx.wake_after(std::time::Duration::from_secs((due - now) as u64));
            }
            return false;
        }
        self.data_rev += 1;
        self.rebuild_index();
        tx.request_poll();
        true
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
        if let Some(indexer) = &self.indexer
            && !self.data.unread
        {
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
        let columns: Vec<(i64, String)> = self.data.columns.iter().map(|c| (c.id, column_name(&c.name))).collect();
        let cx = Context { now: self.time() };
        let mut by_search = FastMap::with_capacity_and_hasher(self.data.searches.len(), Default::default());
        for saved in &self.data.searches {
            let q = Query::parse(&saved.query, &columns);
            let count = self.data.books.iter().filter(|b| q.matches(b, &cx)).count();
            by_search.insert(saved.id, count);
        }
        let total_read_seconds: i64 = self.data.reading.iter().map(|r| r.seconds).sum();
        let pace = Pace::of(&self.data.reading);
        self.index = Index {
            at: cx.now,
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
            return (!cover.failed.load(Ordering::Relaxed)).then(|| cover.pixels.clone());
        }
        let lib = self.lib.as_ref()?;
        let cover = Cover { frame: (w, h), size, ..Cover::default() };
        if let Some(waker) = &self.waker {
            // A cover at the wrong size is better than a blank one until the worker is done.
            if let Some((w, h, rgba)) = sizes.iter().max_by_key(|cover| cover.pixels.size()).and_then(|cover| cover.pixels.to_rgba()) {
                cover.pixels.set(w, h, rgba);
            }
            let failures = cache.failures.clone();
            let sender = cache.worker.get_or_insert_with(|| spawn_cover_workers(lib.root.join(crate::library::DB_NAME), failures, waker.clone()));
            let _ = sender.send((book.id, cover.clone()));
        } else {
            cover.decode(&lib.db.cover(book.id).ok().flatten()?)?;
        }
        let pixels = cover.pixels.clone();
        cache.insert(book.id, cover);
        Some(pixels)
    }

    /// Draws the books again after a cover that could not be read, so that the title shows in its place.
    pub fn cover_news(&mut self) -> bool {
        let news = self.covers.borrow().failures.swap(false, Ordering::Acquire);
        self.data_rev += u64::from(news);
        news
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
        let cx = Context { now: self.time() };
        let saved = match &self.nav {
            Nav::Search(id) => self.data.searches.iter().find(|s| s.id == *id).map(|s| Query::parse(&s.query, &self.index.columns)),
            _ => None,
        };
        let query = Query::parse(&self.search.text, &self.index.columns);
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
        let (books, pace) = (&self.data.books, &self.index.pace);
        indices.sort_by(|&ai, &bi| {
            let order = compare(&books[ai], &books[bi], sort.by, pace);
            if sort.down { order.reverse() } else { order }
        });
        let hero = if self.search.text.trim().is_empty() && matches!(self.nav, Nav::All | Nav::Reading) {
            let started = indices.iter().copied().enumerate().filter(|&(_, i)| books[i].status == Status::Reading && books[i].opened.is_some());
            started.max_by(|a, b| compare(&books[a.1], &books[b.1], SortBy::Opened, pace))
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
        let needle = fold(self.highlight_search.text.trim());
        let mut total_highlights = 0usize;
        let mut total_notes = 0usize;
        let mut by_book: FastMap<BookId, (i64, Vec<usize>)> = FastMap::default();
        for (i, h) in self.data.highlights.iter().enumerate() {
            if !needle.is_empty() && !contains_ci(&h.text, &needle) && !contains_ci(&h.note, &needle) {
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
        if self.incoming.is_empty() {
            self.incoming_total = 0;
            self.added.clear();
            self.missed.clear();
        }
        let library = self.lib.as_ref().and_then(|lib| lib.root.canonicalize().ok());
        let mut known = Vec::new();
        for path in paths {
            let mut missed = Vec::new();
            let books = if path.is_dir() {
                books_in(path, library.as_deref(), &mut missed)
            } else {
                book::format_of(path).map(|_| path.clone()).into_iter().collect()
            };
            if books.is_empty() && missed.is_empty() {
                self.miss(file_name(path), "Ribbon opens EPUB, MOBI, AZW3 and FB2 files.");
            }
            for (folder, why) in missed {
                self.miss(self.tilde(&folder), &why);
            }
            known.extend(books);
        }
        self.incoming_total += known.len();
        let shelf = match &self.nav {
            Nav::Shelf(shelf) => shelf.as_str(),
            _ => "",
        };
        self.incoming.extend(known.into_iter().map(|path| (path, shelf.to_string())));
    }

    pub fn miss(&mut self, name: String, why: &str) {
        self.missed.push((name, why.to_string()));
        self.tell_missed();
    }

    /// Puts all that Ribbon did not add in one message, so that a new failure does not hide the one before it.
    fn tell_missed(&mut self) {
        let reasons = self.missed.chunk_by(|a, b| a.1 == b.1).map(|same| {
            let names: Vec<&str> = same.iter().map(|(name, _)| name.as_str()).collect();
            format!("{}: {}.", names.join(", "), same[0].1.trim_end_matches('.'))
        });
        let list = reasons.collect::<Vec<_>>().join(" ");
        self.notice = Some(if self.missed.len() == 1 { list } else { format!("Ribbon could not add {} files. {list}", self.missed.len()) });
    }

    pub fn take_in_next(&mut self) -> bool {
        let Some(lib) = &self.lib else { return false };
        let Some((path, shelf)) = self.incoming.pop_front() else { return false };
        match lib.add(&path, &shelf, self.time()) {
            Ok(id) => {
                self.added.push(id);
                self.strays.remove(&path);
            }
            // The message waits for the last book, because the window lays out all of a new text for each frame.
            Err(e) => {
                self.missed.push((file_name(&path), e));
                self.untold = true;
            }
        }
        if self.incoming.is_empty() {
            if std::mem::take(&mut self.untold) {
                self.tell_missed();
            }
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

/// Brings the database of a library level with its folder, and takes in the records of a backup that wait there. Returns what the user must know.
fn read_folder(lib: &Library, now: i64) -> Option<String> {
    let read = || {
        let waits = backup::awaits_records(lib)?;
        if waits && backup::import_first(lib) {
            lib.sync(now)?;
            let books = lib.db.book_files().map_err(|e| e.to_string())?;
            return Ok(books.into_iter().filter(|book| !lib.path_of(book).exists()).map(|book| book.path).collect());
        }
        lib.sync(now)?;
        if waits { backup::import(lib).map_err(|e| format!("{e}. The backup is not changed. Correct that file and start Ribbon again.")) } else { Ok(Vec::new()) }
    };
    match read() {
        Ok(missing) if missing.is_empty() => None,
        Ok(missing) => {
            let books = crate::views::plural(missing.len(), "book", "books");
            Some(format!("The backup has no file for {books}. Put the files in the library folder and open Ribbon again: {}", missing.join(", ")))
        }
        Err(e) => Some(e),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The books in a folder and in the folders inside it. The folders that Ribbon passes over go in `missed`, each with the reason.
fn books_in(folder: &Path, library: Option<&Path>, missed: &mut Vec<(PathBuf, String)>) -> Vec<PathBuf> {
    let mut books = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let real = folder.canonicalize().unwrap_or_default();
        if library.is_some_and(|library| real == library || real.parent() == Some(library)) {
            missed.push((folder, "This is a folder of your library, so its books are in Ribbon already.".into()));
            continue;
        }
        if folder.join("META-INF/container.xml").exists() {
            missed.push((folder, "This EPUB is a folder and not a file, so Ribbon cannot open it.".into()));
            continue;
        }
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) => {
                missed.push((folder, format!("Could not read the folder: {e}. Let Ribbon open it, or drop the books themselves.")));
                continue;
            }
        };
        for entry in entries.flatten() {
            let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                if !name.starts_with('.') {
                    folders.push(path);
                }
            } else if book::format_of(&path).is_some() && !book::is_mac_shadow(&name) {
                books.push(path);
            }
        }
    }
    books
}

fn sizes(files: Vec<PathBuf>) -> FastMap<PathBuf, u64> {
    let sized = |file: PathBuf| {
        let size = std::fs::metadata(&file).map_or(0, |about| about.len());
        (file, size)
    };
    files.into_iter().map(sized).collect()
}

/// A list that cannot be read keeps its rows, so that a fault of the database does not look like an empty library.
fn reload<T>(list: &mut Vec<T>, read: rusqlite::Result<Vec<T>>, name: &str, notice: &mut Option<String>) -> bool {
    match read {
        Ok(rows) => {
            *list = rows;
            true
        }
        Err(e) => {
            *notice = Some(format!("Ribbon could not read the {name} of the library: {e}. Quit Ribbon and open it again."));
            false
        }
    }
}

fn spawn_cover_workers(db_path: PathBuf, failures: Arc<AtomicBool>, waker: Waker) -> Sender<(BookId, Cover)> {
    let (tx, rx) = std::sync::mpsc::channel::<(BookId, Cover)>();
    let rx = Arc::new(Mutex::new(rx));
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 4);
    for _ in 0..workers {
        let (rx, db_path, failures, waker) = (rx.clone(), db_path.clone(), failures.clone(), waker.clone());
        std::thread::spawn(move || {
            let conn = Db::open_read_only(&db_path).ok();
            loop {
                let job = {
                    let Ok(guard) = rx.lock() else { return };
                    guard.recv().ok()
                };
                let Some((id, cover)) = job else { return };
                let bytes: Option<Vec<u8>> = conn
                    .as_ref()
                    .and_then(|conn| conn.prepare_cached("SELECT cover FROM books WHERE id = ?1").ok()?.query_row([id], |r| r.get(0)).ok())
                    .flatten();
                if bytes.and_then(|bytes| cover.decode(&bytes)).is_none() {
                    cover.failed.store(true, Ordering::Relaxed);
                    failures.store(true, Ordering::Release);
                    waker();
                }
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

/// Empty cells come first, then the numbers, then the other text. Without groups, 9 < 10 < 1a < 9 is a circle.
fn cmp_cells(a: &str, b: &str) -> std::cmp::Ordering {
    let place = |cell: &str| match cell.trim().parse::<f64>() {
        Ok(number) if number.is_finite() => (1, number),
        _ => (if cell.trim().is_empty() { 0 } else { 2 }, 0.0),
    };
    let (x, y) = (place(a), place(b));
    x.0.cmp(&y.0).then(x.1.total_cmp(&y.1)).then_with(|| cmp_ignore_case(a, b))
}

fn compare(a: &BookRow, b: &BookRow, by: SortBy, pace: &Pace) -> std::cmp::Ordering {
    match by {
        SortBy::Opened => a.opened.cmp(&b.opened).then(a.added.cmp(&b.added)).then(b.id.cmp(&a.id)),
        SortBy::Added => a.added.cmp(&b.added).then(b.id.cmp(&a.id)),
        SortBy::Title => cmp_ignore_case(&a.title, &b.title),
        SortBy::Author => cmp_ignore_case(&a.author, &b.author),
        SortBy::Series => cmp_ignore_case(&a.series, &b.series).then(a.series_index.total_cmp(&b.series_index)),
        SortBy::Tags => cmp_tags(&a.tags, &b.tags),
        SortBy::Rating => a.rating.cmp(&b.rating),
        SortBy::Format => a.format.cmp(&b.format),
        SortBy::Time => pace.seconds(a).cmp(&pace.seconds(b)),
        SortBy::Column(id) => cmp_cells(a.custom.get(&id).map_or("", String::as_str), b.custom.get(&id).map_or("", String::as_str)),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_cover_goes_at_each_size() {
        let mut cache = CoverCache::default();
        for (h, scale) in [(30.0, 2.0), (234.0, 1.0), (234.0, 2.0)] {
            let frame = (h / 1.5, h);
            cache.insert(1, Cover { frame, size: Some(((frame.0 * scale) as u32, (h * scale) as u32)), ..Cover::default() });
        }
        let sizes: Vec<_> = cache.map[&1].iter().filter_map(|cover| cover.size).collect();
        assert_eq!((sizes, cache.order.len()), (vec![(40, 60), (312, 468)], 1));
        cache.insert(2, Cover { frame: (20.0, 30.0), size: Some((40, 60)), ..Cover::default() });
        cache.insert(2, Cover { frame: (156.0, 234.0), size: None, ..Cover::default() });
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

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ribbon-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn app(home: &Path) -> App {
        App { demo: true, ..App::blank(home.to_path_buf()) }
    }

    #[test]
    fn a_library_that_is_gone_or_a_config_that_does_not_parse_gives_a_notice() {
        let home = scratch("launch");
        let (config, root) = (home.join("config.json"), home.join("Disk/Ribbon"));
        let launch = || {
            let mut app = app(&home);
            app.open_saved(&config);
            app
        };
        let first = launch();
        assert_eq!((first.notice, first.location), (None, home.join("Books/Ribbon")));

        std::fs::write(&config, serde_json::json!({ "library": root }).to_string()).unwrap();
        let mut gone = launch();
        assert!(gone.notice.as_ref().is_some_and(|n| n.contains(&gone.tilde(&root))) && !root.exists());
        assert_eq!(gone.location, root);
        gone.create_library();
        assert_eq!((gone.notice, gone.screen == Screen::Library), (None, true));
        assert!(launch().lib.is_some());

        std::fs::write(&config, "{\"libr").unwrap();
        let mut cut = launch();
        assert!(cut.notice.is_some() && cut.lib.is_none());
        cut.choose_location(root.clone());
        assert_eq!(cut.location, root);
        cut.choose_location(home.clone());
        assert_eq!(cut.location, home.join("Ribbon"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn nothing_opens_a_library_while_a_restore_runs() {
        let home = scratch("restoring");
        let mut app = app(&home);
        let (send, done) = std::sync::mpsc::channel();
        app.restoring = Some(done);
        app.notice = Some("Fetching".into());
        app.create_library();
        app.restore("ada/ribbon-library".into(), false);
        assert!(app.lib.is_none() && !app.location.exists() && !app.finish_restore());
        assert_eq!(app.notice.as_deref(), Some("Fetching"));
        send.send(Ok((app.location.clone(), None))).unwrap();
        assert!(app.finish_restore() && app.lib.is_some() && app.notice.is_none());

        let (send, done) = std::sync::mpsc::channel();
        app.restoring = Some(done);
        drop(send);
        assert!(app.finish_restore() && !app.is_restoring() && app.notice.is_some());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_list_that_cannot_be_read_keeps_its_rows_and_gives_a_notice() {
        let home = scratch("unread");
        let mut app = app(&home);
        app.create_library();
        let db = rusqlite::Connection::open(app.location.join(crate::library::DB_NAME)).unwrap();
        db.execute_batch("INSERT INTO books (id, path, title, format, added) VALUES (1, 'a.fb2', 'A', 'fb2', 1), (2, 'b.fb2', 'B', 'fb2', 1)").unwrap();
        app.refresh();
        assert_eq!((app.data.books.len(), &app.notice), (2, &None));

        db.execute_batch("INSERT INTO books (id, path, title, format, added) VALUES (3, 'c.fb2', 'C', 'fb2', 1); INSERT INTO highlights (book, chapter, start_block, start_offset, end_block, end_offset, text, created) VALUES (1, 0, 'II', 0, 0, 0, 'x', 1)").unwrap();
        app.refresh();
        assert_eq!(app.data.books.len(), 3, "a bad highlight does not hide the books");
        assert!(app.notice.take().is_some_and(|n| n.contains("highlights")));

        db.execute_batch("UPDATE books SET series_index = 'II' WHERE id = 1; DELETE FROM highlights").unwrap();
        app.refresh();
        assert_eq!((app.data.books.len(), app.data.unread), (3, true));
        assert!(app.notice.take().is_some_and(|n| n.contains("books")));

        let root = app.location.clone();
        app.open_library(&root);
        assert_eq!((app.data.books.len(), app.data.unread, app.notice.is_some()), (0, true, true));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_cover_that_cannot_be_read_gives_way_to_the_title() {
        let home = scratch("cover");
        let mut app = App { waker: Some(Arc::new(|| {})), ..app(&home) };
        app.create_library();
        let db = &app.lib.as_ref().unwrap().db;
        let id = db.add_book("a.fb2", "fb2", &book::Meta::default(), (1, 1), Some(b"not a picture"), 1).unwrap();
        app.refresh();
        let book = app.book(id).unwrap().clone();
        assert!(app.cover(&book, 40.0, 60.0).is_some());
        let rev = app.data_rev;
        while !app.cover_news() {
            std::thread::yield_now();
        }
        assert!(app.cover(&book, 40.0, 60.0).is_none() && app.data_rev > rev);
        app.drop_cover(id);
        assert!(app.cover(&book, 40.0, 60.0).is_some(), "a new cover gets a new try");
        let _ = std::fs::remove_dir_all(&home);
    }

    fn add(app: &App, path: &str, meta: book::Meta, added: i64) -> BookId {
        app.lib.as_ref().unwrap().db.add_book(path, "fb2", &meta, (1, 1), None, added).unwrap()
    }

    #[test]
    fn the_book_read_last_stands_first_in_each_sort() {
        let home = scratch("hero");
        let mut app = app(&home);
        app.create_library();
        for (title, added, opened) in [("Zorba", 1, 50), ("Adam Bede", 2, 40), ("Beowulf", 3, 0)] {
            let id = add(&app, title, book::Meta { title: title.into(), ..book::Meta::default() }, added);
            if opened > 0 {
                app.lib.as_ref().unwrap().db.save_place(id, Default::default(), 0.5, &Default::default(), opened).unwrap();
            }
        }
        app.refresh();
        for (by, down) in [(SortBy::Opened, true), (SortBy::Added, true), (SortBy::Title, false), (SortBy::Author, false)] {
            app.grid_sort = Sort { by, down };
            let (shown, _, hero) = app.shown_with_hero();
            let (at, i) = hero.unwrap();
            assert_eq!((app.data.books[i].title.as_str(), shown[at]), ("Zorba", i));
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_typed_apostrophe_finds_the_curly_one_in_highlights_and_notes() {
        let mut app = App::blank(PathBuf::new());
        let mark = |text: &str, note: &str| Highlight { book: 1, text: text.into(), note: note.into(), ..Highlight::default() };
        app.data.highlights = vec![mark("The Bird’s eye", ""), mark("x", "bird's"), mark("birds", "")];
        for typed in ["bird's", "BIRD’S "] {
            app.highlight_search = TextEdit::new(typed);
            assert_eq!(app.highlights_view().total_highlights, 2, "{typed}");
        }
    }

    #[test]
    fn a_sorted_column_agrees_with_what_it_shows() {
        let home = scratch("columns");
        let mut app = app(&home);
        app.create_library();
        let column = app.lib.as_ref().unwrap().db.add_column("Pages").unwrap();
        for (title, words, pages) in [("fast", 90_000, "1000"), ("none", 85_000, "9"), ("slow", 80_000, "about 5"), ("blank", 1, ""), ("long", 95_000, "10"), ("mixed", 2, "1a")] {
            let id = add(&app, title, book::Meta { title: title.into(), ..book::Meta::default() }, 1);
            let db = &app.lib.as_ref().unwrap().db;
            db.set_words(id, words).unwrap();
            db.set_cell(id, column, pages).unwrap();
            let seconds = match title { "fast" => 3600, "slow" => 7200, _ => continue };
            db.add_reading(Read { book: id, day: 1, seconds, words: if title == "fast" { 18_000 } else { 24_000 } }).unwrap();
        }
        app.refresh();
        app.table = true;
        let mut order = |by| {
            app.table_sort = Some(Sort { by, down: false });
            app.shown_indices().0.iter().map(|&i| app.data.books[i].title.clone()).collect::<Vec<_>>()
        };
        assert_eq!(order(SortBy::Time), ["blank", "mixed", "fast", "none", "slow", "long"]);
        assert_eq!(order(SortBy::Column(column)), ["blank", "none", "long", "fast", "mixed", "slow"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn a_dropped_folder_gives_the_books_of_each_folder_inside_it() {
        let home = scratch("deep");
        let mut app = app(&home);
        app.create_library();
        for folder in ["Eliot/Early", ".git", "Emma.epub", "Books/Ribbon/Sea"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        for file in ["top.epub", "Eliot/Middlemarch.EPUB", "Eliot/._Middlemarch.epub", "Eliot/Early/Romola.fb2", "Eliot/cover.jpg", ".git/a.epub", "Emma.epub/Emma.epub", "Books/.hack.fb2", "Books/Ribbon/a.fb2", "Books/Ribbon/Sea/b.fb2"] {
            std::fs::write(home.join(file), "").unwrap();
        }
        std::os::unix::fs::symlink(&home, home.join("Eliot/loop")).unwrap();
        app.take_in(std::slice::from_ref(&home));
        let mut found: Vec<_> = app.incoming.iter().map(|(book, _)| book.strip_prefix(&home).unwrap().display().to_string()).collect();
        found.sort();
        assert_eq!(found, ["Books/.hack.fb2", "Eliot/Early/Romola.fb2", "Eliot/Middlemarch.EPUB", "Emma.epub/Emma.epub", "top.epub"]);
        assert!(app.notice.take().is_some_and(|n| n.starts_with("~/Books/Ribbon: ")), "the books of the library get no copy");
        app.incoming.clear();
        std::fs::create_dir_all(home.join("Emma.epub/META-INF")).unwrap();
        std::fs::write(home.join("Emma.epub/META-INF/container.xml"), "").unwrap();
        app.take_in(&[home.join("Emma.epub"), home.join("Books/Ribbon/Sea")]);
        assert!(app.incoming.is_empty() && app.notice.is_some_and(|n| n.contains("~/Emma.epub: ") && n.contains("~/Books/Ribbon/Sea: ")));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_book_dropped_on_the_first_screen_waits_for_the_library() {
        let home = scratch("early");
        let mut app = app(&home);
        std::fs::write(home.join("a.fb2"), BOOK).unwrap();
        app.take_in(&[home.join("a.fb2")]);
        assert!(!app.take_in_next());
        app.create_library();
        assert!(app.take_in_next());
        assert_eq!((app.data.books.len(), app.incoming.len()), (1, 0));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_book_goes_to_the_shelf_that_was_open_when_it_came() {
        let home = scratch("batch");
        let mut app = app(&home);
        app.create_library();
        for (i, nav) in [Nav::Shelf("Sea".into()), Nav::All, Nav::Shelf("Moor".into())].into_iter().enumerate() {
            app.go(nav);
            let sources = ["a", "b"].map(|name| home.join(format!("{name}{i}.fb2")));
            for source in &sources {
                std::fs::write(source, BOOK.replace("Nellie", &source.display().to_string())).unwrap();
            }
            app.take_in(&sources);
        }
        while app.take_in_next() {}
        let shelves: Vec<_> = app.data.books.iter().map(|b| b.shelf()).collect();
        assert_eq!(shelves, ["Sea", "Sea", "", "", "Moor", "Moor"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn one_message_names_each_file_that_ribbon_did_not_add() {
        let home = scratch("missed");
        let mut app = app(&home);
        app.create_library();
        let file = |name: &str, text: &str| {
            std::fs::write(home.join(name), text).unwrap();
            home.join(name)
        };
        let good = file("good.fb2", BOOK);
        let batch = [file("bad1.epub", "x"), file("notes.pdf", ""), file("bad2.epub", "x"), good];
        app.take_in(&batch);
        assert_eq!(app.incoming.len(), 3);
        while app.take_in_next() {}
        assert_eq!(app.added, [app.data.books[0].id]);
        let notice = app.notice.take().unwrap();
        assert!(notice.contains(" 3 files") && ["notes.pdf: ", "bad1.epub, bad2.epub: "].iter().all(|names| notice.contains(names)), "{notice}");
        let other = file("other.fb2", &BOOK.replace("Nellie", "Roi des Belges"));
        app.take_in(&[other, home.join("bad1.epub")]);
        app.take_in_next();
        let id = app.data.books[0].id;
        crate::actions::open(&mut app, id);
        assert_eq!(app.added.len(), 1, "a book that opens during the copy keeps the count");
        while app.take_in_next() {}
        crate::actions::open(&mut app, id);
        assert!(app.added.is_empty());
        assert!(app.notice.is_some_and(|n| n.starts_with("bad1.epub: ")), "a new batch starts a new list");
        assert_eq!(app.data.books.len(), 2);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_page_or_a_filter_goes_with_its_shelf_or_series() {
        let home = scratch("gone");
        let mut app = app(&home);
        app.create_library();
        let folder = |name: &str| app.location.join(name);
        let (sea, moor) = (folder("Sea"), folder("Moor"));
        let whales = |series: &str| book::Meta { title: "A".into(), series: series.into(), ..book::Meta::default() };
        let id = add(&app, "a.fb2", whales("Whalse"), 1);
        for (shelf, last) in [("Sea", false), ("Moor", true)] {
            std::fs::create_dir_all(&sea).unwrap();
            std::fs::create_dir_all(&moor).unwrap();
            app.refresh();
            app.go(Nav::Shelf(shelf.into()));
            app.narrow(Some(shelf.into()));
            app.refresh();
            assert!(app.nav == Nav::Shelf(shelf.into()) && app.shelf.as_deref() == Some(shelf));
            std::fs::remove_dir(app.location.join(shelf)).unwrap();
            app.refresh();
            assert!(app.nav == Nav::All && app.shelf.is_none());
            app.go(Nav::Shelf(String::new()));
            app.narrow(Some(String::new()));
            if last {
                std::fs::remove_dir(&sea).unwrap();
            }
            app.refresh();
            assert_eq!((app.nav == Nav::All, app.shelf.is_none()), (last, last), "the row of the loose books goes with the last shelf");
        }

        app.go(Nav::Series("Whalse".into()));
        app.refresh();
        assert!(app.nav == Nav::Series("Whalse".into()));
        app.lib.as_ref().unwrap().db.set_meta(id, &whales("Whales")).unwrap();
        app.refresh();
        assert!(app.nav == Nav::All);
        let _ = std::fs::remove_dir_all(&home);
    }

    // Windows does not move a folder while a file in it is open.
    #[cfg(unix)]
    #[test]
    fn a_library_folder_that_moved_does_not_come_back_empty() {
        let home = scratch("moved");
        let (root, new) = (home.join("Ribbon"), home.join("Books"));
        let mut app = App::blank(home.clone());
        app.open_library(&root);
        std::fs::rename(&root, &new).unwrap();
        app.keep_backup(None);
        let why = loop {
            match app.backup() {
                Backup::Failed(why) => break why,
                _ => std::thread::yield_now(),
            }
        };
        assert!(!root.exists(), "{why}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_restore_that_stopped_gives_a_notice_and_does_not_open_as_a_library() {
        let home = scratch("half");
        let (config, root) = (home.join("config.json"), home.join("Disk/Ribbon"));
        let launch = || {
            let mut app = app(&home);
            app.open_saved(&config);
            app
        };
        keep_restoring(&config, Some(&root)).unwrap();
        assert_eq!(launch().notice, None, "there is no folder to delete");

        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(backup::RECORDS), "{\"books\": []}").unwrap();
        let mut half = launch();
        let stopped = half.notice.take().unwrap();
        assert!(stopped.contains(&half.tilde(&root)));
        half.create_library();
        assert_eq!((half.notice.take(), half.is_restoring(), half.lib.is_none()), (Some(stopped.clone()), false, true));
        half.restore("ada/ribbon-library".into(), false);
        assert_eq!((half.notice.take(), half.is_restoring(), root.exists()), (Some(stopped.clone()), false, true));
        std::fs::remove_dir_all(&root).unwrap();
        half.create_library();
        assert!(half.lib.is_some());
        half.restore("ada/ribbon-library".into(), false);
        assert!(half.notice.take().is_some_and(|notice| notice.contains("has files in it already")) && !half.is_restoring());
        keep_restoring(&config, None).unwrap();
        assert!(!config.exists());

        let library = home.join("Books/Ribbon");
        Library::open(&library).unwrap();
        std::fs::write(&config, serde_json::json!({ "library": library }).to_string()).unwrap();
        keep_restoring(&config, Some(&root)).unwrap();
        let open = launch();
        assert_eq!((open.lib.is_some(), open.location == library, open.notice), (true, true, Some(stopped)));
        keep_restoring(&config, None).unwrap();
        let open = launch();
        assert_eq!((open.lib.is_some(), open.notice), (true, None));
        let _ = std::fs::remove_dir_all(&home);
    }

    const BOOK: &str = "<FictionBook><description><title-info><book-title>Heart of Darkness</book-title></title-info></description><body><section><p>The Nellie.</p></section></body></FictionBook>";

    #[cfg(unix)]
    #[test]
    fn a_change_in_the_folder_shows_while_ribbon_runs() {
        let home = scratch("follow");
        let mut app = app(&home);
        app.create_library();
        let root = app.location.clone();
        let look = |app: &mut App| {
            app.look_again();
            let new = app.incoming.len();
            while app.take_in_next() {}
            (new, app.notice.take().is_some())
        };
        let paths = |app: &App| app.data.books.iter().map(|b| b.path.clone()).collect::<Vec<_>>();
        assert_eq!(look(&mut app), (0, false));
        std::fs::write(root.join("a.fb2"), BOOK).unwrap();
        std::fs::write(root.join("bad.epub"), "half").unwrap();
        std::fs::write(root.join("._a.fb2"), "not a book").unwrap();
        assert_eq!(look(&mut app), (2, true));
        assert_eq!((paths(&app), look(&mut app)), (vec!["a.fb2".to_string()], (0, false)), "a file that Ribbon cannot read gives one message");
        std::fs::write(root.join("bad.epub"), "more than half").unwrap();
        assert_eq!(look(&mut app), (1, true));
        assert_eq!(std::fs::read_dir(&root).unwrap().flatten().filter(|e| book::format_of(&e.path()).is_some()).count(), 3, "no file gets a copy");

        let id = app.data.books[0].id;
        std::fs::create_dir(root.join("Russians")).unwrap();
        std::fs::write(root.join("bad.epub"), "much more than half").unwrap();
        app.look_again();
        std::fs::rename(root.join("a.fb2"), root.join("Russians/a.fb2")).unwrap();
        crate::actions::open(&mut app, id);
        assert!(app.reader.take().is_some() && app.notice.is_none() && app.incoming.len() == 1, "a book that moved opens while others wait");
        assert_eq!(look(&mut app), (1, true));
        assert_eq!((paths(&app), app.data.shelves.as_slice()), (vec!["Russians/a.fb2".to_string()], ["Russians".to_string()].as_slice()));

        let source = home.join("b.fb2");
        std::fs::write(&source, BOOK).unwrap();
        std::fs::rename(&root, home.join("Elsewhere")).unwrap();
        assert_eq!(look(&mut app), (0, true));
        app.take_in(&[source]);
        assert!(app.take_in_next() && app.notice.take().is_some());
        app.sheet = Some(Sheet::Remove(vec![id]));
        crate::actions::remove(&mut app);
        assert!(app.notice.is_some() && app.data.books.len() == 1 && !root.exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_folder_of_books_is_read_before_its_library_opens() {
        let home = scratch("prepare");
        let mut app = app(&home);
        let open = |app: &mut App| {
            app.create_library();
            assert!(app.lib.is_none() && app.is_restoring() && app.notice.is_some());
            while !app.finish_restore() {
                std::thread::yield_now();
            }
        };
        std::fs::create_dir_all(app.location.join(crate::library::DB_NAME).join("no database")).unwrap();
        app.create_library();
        assert!(app.lib.is_none() && app.notice.take().is_some());
        std::fs::remove_dir_all(app.location.join(crate::library::DB_NAME)).unwrap();
        std::fs::write(app.location.join("a.fb2"), BOOK).unwrap();
        std::fs::write(app.location.join(backup::RECORDS), "<<<<<<< HEAD").unwrap();
        open(&mut app);
        assert_eq!((app.data.books.len(), app.screen == Screen::Library), (1, true));
        assert!(app.notice.is_some_and(|n| n.contains(backup::RECORDS)));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_added_search_loses_a_book_when_its_time_ends() {
        const HOUR: i64 = 3600;
        let home = scratch("aged");
        let mut app = App { now: 1_000_000, ..app(&home) };
        app.create_library();
        add(&app, "a.fb2", book::Meta::default(), app.now);
        let db = &app.lib.as_ref().unwrap().db;
        db.save_search("New", "added:today").unwrap();
        let search = Nav::Search(db.searches().unwrap()[0].id);
        app.refresh();
        let counts = |app: &App| (app.nav_count(&search), app.shown_indices().0.len());
        for (nav, query) in [(search.clone(), ""), (Nav::All, "-added:2d or added:today")] {
            app.now = 1_000_000;
            app.refresh();
            app.go(nav);
            app.search = TextEdit::new(query);
            assert_eq!(counts(&app), (1, 1));
            app.now += 24 * HOUR;
            assert!(!app.keep_time(&mut Tx::default()));
            app.now += 1;
            assert!(app.keep_time(&mut Tx::default()));
            assert_eq!(counts(&app), (0, 0));
            assert!(!app.keep_time(&mut Tx::default()));
        }
        app.now = 1_000_000 + 48 * HOUR + 1;
        assert!(app.keep_time(&mut Tx::default()));
        assert_eq!(counts(&app), (0, 1));

        app.now = 1_000_000;
        app.refresh();
        app.keep_time(&mut Tx::default());
        app.now += 60;
        app.keep_time(&mut Tx::default());
        assert_eq!(app.wake, 1_000_000 + HOUR, "a timer that still runs does not get a second one");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_read_is_not_a_wrong_file_type() {
        use std::os::unix::fs::PermissionsExt;
        let home = scratch("folder");
        let (shut, open) = (home.join("shut"), home.join("open"));
        std::fs::create_dir(&shut).unwrap();
        std::fs::create_dir(&open).unwrap();
        std::fs::write(open.join("a.fb2"), "").unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
        let mut app = app(&home);
        app.take_in(&[shut.clone(), open]);
        assert!(app.notice.take().is_some_and(|n| n.contains("~/shut")));
        assert_eq!(app.incoming.len(), 1);
        app.incoming.clear();
        app.take_in(std::slice::from_ref(&home));
        assert!(app.notice.take().is_some_and(|n| n.contains("~/shut")));
        assert_eq!(app.incoming.len(), 1, "a folder that Ribbon cannot read does not hide the books beside it");
        app.take_in(&[home.join("notes.txt")]);
        assert!(app.notice.is_some_and(|n| n.contains("EPUB")));
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }
}
