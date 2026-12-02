//! What the app knows while it runs, and the actions that change it.

use crate::book;
use crate::fetch::Fetch;
use crate::library::Library;
use crate::library::backup;
use crate::library::db::{BookId, BookRow, Highlight, Named, Read, Status};
use crate::library::search::{Context, Query};
use crate::reader::Reader;
use rune::{Pixels, TextEdit, Waker};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
pub enum Screen {
    FirstRun,
    Library,
    Reader,
    /// The sheet of control states, which only a scene opens.
    States,
}

/// The row of the sidebar that is open.
#[derive(Clone, PartialEq)]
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

#[derive(Clone, Copy, PartialEq)]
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

#[derive(Clone, Copy, PartialEq)]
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
    /// The repository on GitHub to fetch a library from.
    Restore,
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

pub struct App {
    pub now: i64,
    pub screen: Screen,
    pub home: PathBuf,
    /// Where the first-run screen offers to make the library.
    pub location: PathBuf,
    pub lib: Option<Library>,
    pub data: Data,
    pub nav: Nav,
    pub table: bool,
    pub grid_sort: Sort,
    pub table_sort: Sort,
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
    pub covers: HashMap<BookId, Pixels>,
    pub hover: Option<&'static str>,
    pub sheet: Option<Sheet>,
    pub reader: Option<Reader>,
    pub fetch: Option<Fetch>,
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
            nav: Nav::All,
            table: false,
            grid_sort: Sort { by: SortBy::Opened, down: true },
            table_sort: Sort { by: SortBy::Added, down: true },
            search: TextEdit::new(""),
            highlight_search: TextEdit::new(""),
            shelf: None,
            selected: BTreeSet::new(),
            anchor: None,
            pointed: None,
            folded: BTreeSet::new(),
            covers: HashMap::new(),
            hover: None,
            sheet: None,
            reader: None,
            fetch: None,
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
                self.folded = lib.db.setting("folded").unwrap_or_default().split('|').filter(|title| !title.is_empty()).map(String::from).collect();
                self.lib = Some(lib);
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
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => false,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            std::thread::sleep(LOOK);
                            false
                        }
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

    /// Fetches a backup from GitHub into the place where the library goes, on a thread.
    pub fn restore(&mut self, repository: String) {
        let (send, done) = std::sync::mpsc::channel();
        let (into, waker) = (self.location.clone(), self.waker.clone());
        self.notice = Some(format!("Fetching {repository} from GitHub…"));
        self.restoring = Some(done);
        std::thread::spawn(move || {
            let _ = send.send(backup::restore(&repository, &into).map(|()| into));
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
        self.selected.retain(|id| self.data.books.iter().any(|b| b.id == *id));
        for book in self.data.books.iter().filter(|b| b.has_cover) {
            if !self.covers.contains_key(&book.id)
                && let Some(pixels) = db.cover(book.id).ok().flatten().as_deref().and_then(decode)
            {
                self.covers.insert(book.id, pixels);
            }
        }
    }

    pub fn book(&self, id: BookId) -> Option<&BookRow> {
        self.data.books.iter().find(|b| b.id == id)
    }

    fn context(&self) -> (Vec<(i64, String)>, i64) {
        (self.data.columns.iter().map(|c| (c.id, c.name.to_lowercase().replace(' ', "-"))).collect(), self.time())
    }

    /// The time in seconds since 1970. A scene's clock stands still.
    pub fn time(&self) -> i64 {
        if self.demo { self.now } else { now() }
    }

    /// The books a sidebar row holds.
    pub fn in_nav(&self, nav: &Nav) -> Vec<&BookRow> {
        let (columns, now) = self.context();
        let cx = Context { columns: &columns, now };
        let saved = match nav {
            Nav::Search(id) => self.data.searches.iter().find(|s| s.id == *id).map(|s| Query::parse(&s.query)),
            _ => None,
        };
        self.data.books.iter().filter(|b| match nav {
            Nav::All | Nav::Highlights | Nav::Stats => true,
            Nav::Reading => b.status == Status::Reading,
            Nav::Want => b.status == Status::Want,
            Nav::Finished => b.status == Status::Finished,
            Nav::Shelf(shelf) => b.shelf() == shelf,
            Nav::Series(series) => b.series == *series,
            Nav::Search(_) => saved.as_ref().is_some_and(|q| q.matches(b, &cx)),
        }).collect()
    }

    /// The books on screen: the open sidebar row, narrowed by the shelf filter and the search field, in order.
    pub fn shown(&self) -> Vec<&BookRow> {
        let (columns, now) = self.context();
        let cx = Context { columns: &columns, now };
        let query = Query::parse(&self.search.text);
        let on_shelf = |b: &BookRow| self.shelf.as_deref().is_none_or(|shelf| b.shelf() == shelf);
        let mut books: Vec<&BookRow> = self.in_nav(&self.nav).into_iter().filter(|b| on_shelf(b) && query.matches(b, &cx)).collect();
        let sort = if self.table { self.table_sort } else { self.grid_sort };
        books.sort_by(|a, b| {
            let order = compare(a, b, sort.by);
            if sort.down { order.reverse() } else { order }
        });
        books
    }

    pub fn size(&self) -> u64 {
        self.data.books.iter().map(|b| b.size).sum()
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
        self.selected = if on { self.shown().iter().map(|b| b.id).collect() } else { BTreeSet::new() };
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
        let shown: Vec<BookId> = self.shown().iter().map(|b| b.id).collect();
        let ends = self.anchor.filter(|_| range).and_then(|anchor| Some((shown.iter().position(|b| *b == anchor)?, shown.iter().position(|b| *b == id)?)));
        match ends {
            Some((a, b)) => self.selected.extend(&shown[a.min(b)..=a.max(b)]),
            None if !self.selected.remove(&id) => drop(self.selected.insert(id)),
            None => {}
        }
        self.anchor = Some(id);
    }
}

fn compare(a: &BookRow, b: &BookRow, by: SortBy) -> std::cmp::Ordering {
    let text = |x: &str, y: &str| x.to_lowercase().cmp(&y.to_lowercase());
    match by {
        SortBy::Opened => a.opened.cmp(&b.opened).then(a.added.cmp(&b.added)).then(b.id.cmp(&a.id)),
        SortBy::Added => a.added.cmp(&b.added).then(b.id.cmp(&a.id)),
        SortBy::Title => text(&a.title, &b.title),
        SortBy::Author => text(&a.author, &b.author),
        SortBy::Series => text(&a.series, &b.series).then(a.series_index.total_cmp(&b.series_index)),
        SortBy::Tags => text(&a.tags.join(", "), &b.tags.join(", ")),
        SortBy::Rating => a.rating.cmp(&b.rating),
        SortBy::Format => a.format.cmp(&b.format),
        SortBy::Words => a.words.cmp(&b.words),
        SortBy::Column(id) => text(a.custom.get(&id).map_or("", String::as_str), b.custom.get(&id).map_or("", String::as_str)),
    }
}

/// A stored cover as pixels the window can draw.
pub fn decode(bytes: &[u8]) -> Option<Pixels> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let pixels = Pixels::new();
    pixels.set(image.width(), image.height(), image.into_raw());
    Some(pixels)
}
