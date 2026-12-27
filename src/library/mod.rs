pub mod backup;
pub mod db;
pub mod search;
pub mod text;

use crate::book::{self, Meta};
use crate::hash::{FastMap, FastSet};
use db::{BookId, BookRow, Db};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const DB_NAME: &str = "library.db";
/// Why `Library::add` does not add a book that is there. The user can also see this text.
pub const KNOWN: &str = "This book is already in the library.";

const COVER_RULES: &str = "3";
const SHELF_ORDER: &str = "shelves";

pub struct Library {
    pub root: PathBuf,
    pub db: Db,
    /// Each path that a book had, folded. Only the text of a path decides this, so it is never out of date.
    folded: RefCell<FastMap<String, Rc<Folded>>>,
}

struct Folded {
    path: String,
    /// The name that `own_name` gives.
    name: String,
}

/// What changed in the folder of the library outside Ribbon.
pub struct Followed {
    pub moved: bool,
    pub new: Vec<PathBuf>,
}

impl Library {
    pub fn open(root: &Path) -> Result<Library, String> {
        fs::create_dir_all(root).map_err(|e| format!("Could not make {}: {e}", root.display()))?;
        let db = Db::open(&root.join(DB_NAME)).map_err(|e| format!("Could not open {DB_NAME}: {e}"))?;
        Ok(Library { root: root.to_path_buf(), db, folded: RefCell::default() })
    }

    /// Opens a library that was open before. A folder that the user moved does not come back as an empty library.
    pub fn reopen(root: &Path) -> Result<Library, String> {
        is_there(root)?;
        Library::open(root)
    }

    pub fn is_there(&self) -> Result<(), String> {
        is_there(&self.root)
    }

    pub fn add(&self, source: &Path, shelf: &str, now: i64) -> Result<BookId, String> {
        let found = Found::read(source)?;
        let own = self.own_file(source);
        let own_path = own.as_ref().map(|file| backup::fold(&self.relative(file)));
        let paths = self.paths()?;
        let alike: Vec<BookId> = paths.iter().filter(|(_, path)| path.name == found.name || Some(&path.path) == own_path.as_ref()).map(|(id, _)| *id).collect();
        let books = self.db.books_like(found.size, &found.meta, &alike).map_err(|e| e.to_string())?;
        let lost = self.lost_book(&books, &found, shelf);
        let known = match own.as_ref().and_then(|file| file.canonicalize().ok()) {
            Some(file) => books.iter().any(|b| self.path_of(b).canonicalize().is_ok_and(|path| path == file)),
            // A library can have two copies of a book, and the one that lost its file gets it back.
            None => lost.is_none_or(|b| b.size != found.size) && books.iter().any(|b| b.size == found.size && same_bytes(source, &self.path_of(b))),
        };
        if known {
            return Err(KNOWN.into());
        }
        let id = lost.map(|b| b.id);
        let put = |file: &Path| self.db.transaction(|db| record(db, &self.relative(file), &found, id, now)).map_err(|e| e.to_string());
        if let Some(file) = own {
            return put(&file);
        }
        let shelf = lost.filter(|_| shelf.is_empty()).map_or(shelf, |b| b.shelf());
        let folder = self.folder(shelf)?;
        let target = self.free_path(&paths, &folder, &file_stem(&found.meta), found.format, id);
        let copied = fs::copy(source, &target).map_err(|e| format!("Could not copy the book: {e}"));
        copied.and_then(|_| put(&target)).inspect_err(|_| drop(fs::remove_file(&target)))
    }

    fn lost_book<'a>(&self, books: &'a [BookRow], found: &Found, shelf: &str) -> Option<&'a BookRow> {
        books
            .iter()
            .filter(|b| found.is_of(b, &own_name(&b.path)) && !self.path_of(b).exists())
            .max_by_key(|b| (b.size == found.size, b.title == found.meta.title, b.shelf() == shelf))
    }

    /// The path in the library of a file that is there already, where `sync` looks for books.
    fn own_file(&self, source: &Path) -> Option<PathBuf> {
        let source = source.canonicalize().ok()?;
        let file = self.root.join(source.strip_prefix(self.root.canonicalize().ok()?).ok()?);
        self.files().contains(&file).then_some(file)
    }

    pub(crate) fn relative(&self, file: &Path) -> String {
        let rel = file.strip_prefix(&self.root).unwrap_or(file);
        rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
    }

    pub fn path_of(&self, book: &BookRow) -> PathBuf {
        book.path.split('/').fold(self.root.clone(), |path, part| path.join(part))
    }

    pub fn shelves(&self) -> Vec<String> {
        let mut shelves: Vec<_> = fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| (e.metadata().and_then(|m| m.created()).ok(), e.file_name().to_string_lossy().into_owned()))
            .filter(|(_, name)| !name.starts_with('.'))
            .collect();
        // Git makes the folders of a restored library in its own order, so a restore keeps the order in the settings.
        let restored: Vec<String> = self.db.setting(SHELF_ORDER).and_then(|names| serde_json::from_str(&names).ok()).unwrap_or_default();
        shelves.sort_by_cached_key(|(created, name)| (restored.iter().position(|shelf| shelf == name).unwrap_or(restored.len()), *created, name.to_lowercase()));
        shelves.into_iter().map(|(_, name)| name).collect()
    }

    pub fn add_shelf(&self, name: &str) -> Result<(), String> {
        self.folder(name).map(drop)
    }

    /// The folder of a shelf, by the name that it has on the disk: a new shelf gets a clean name, but the file manager can make other names.
    fn folder(&self, shelf: &str) -> Result<PathBuf, String> {
        self.is_there()?;
        if shelf.is_empty() {
            return Ok(self.root.clone());
        }
        let known = self.shelves().iter().any(|name| backup::fold(name) == backup::fold(shelf));
        let folder = self.root.join(if known { shelf.to_string() } else { clean(shelf) });
        // macOS finds a folder also by a name with another letter case or Unicode form.
        let real = fs::create_dir_all(&folder).and_then(|()| Ok((folder.canonicalize()?, self.root.canonicalize()?)));
        let (real, root) = real.map_err(|e| format!("Could not make {}: {e}", folder.display()))?;
        Ok(real.file_name().filter(|_| real.parent() == Some(root.as_path())).map_or(folder, |name| self.root.join(name)))
    }

    /// Moves the books one after the other, and stops at the first one that it cannot move.
    pub fn shelve(&self, books: &[BookRow], shelf: &str) -> Result<(), String> {
        let folder = self.folder(shelf)?;
        let mut paths = self.paths()?;
        for book in books {
            let from = self.path_of(book);
            if from.parent() == Some(folder.as_path()) {
                continue;
            }
            let stem = from.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let to = self.free_path(&paths, &folder, &stem, &book.format, Some(book.id));
            fs::rename(&from, &to).map_err(|e| format!("Could not move {}: {e}", book.title))?;
            let path = self.relative(&to);
            self.db.set_path(book.id, &path).map_err(|e| e.to_string()).inspect_err(|_| drop(fs::rename(&to, &from)))?;
            paths.insert(book.id, self.folded(path));
        }
        Ok(())
    }

    /// The path of each book.
    fn paths(&self) -> Result<FastMap<BookId, Rc<Folded>>, String> {
        let paths = self.db.book_paths().map_err(|e| e.to_string())?;
        Ok(paths.into_iter().map(|(id, path)| (id, self.folded(path))).collect())
    }

    fn folded(&self, path: String) -> Rc<Folded> {
        let mut folded = self.folded.borrow_mut();
        folded.entry(path).or_insert_with_key(|path| Rc::new(Folded { path: backup::fold(path), name: own_name(path) })).clone()
    }

    /// A path with no file, that no other book has: a book whose file went away keeps its path.
    fn free_path(&self, paths: &FastMap<BookId, Rc<Folded>>, folder: &Path, stem: &str, ext: &str, of: Option<BookId>) -> PathBuf {
        let taken = |path: String| paths.iter().any(|(id, other)| Some(*id) != of && other.path == path);
        (1..)
            .map(|n| folder.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} {n}.{ext}") }))
            .find(|p| !p.exists() && !taken(backup::fold(&self.relative(p))))
            .unwrap_or_else(|| folder.join(format!("{stem}.{ext}")))
    }

    pub fn remove(&self, books: &[BookRow]) -> Result<(), String> {
        // On macOS each request starts a process and waits for Finder. All its paths go on one command line, which holds 1 MB.
        let at_once = if cfg!(target_os = "macos") { 100 } else { 1 };
        books.chunks(at_once).try_for_each(|some| self.remove_with(some, |files| trash::delete_all(files)))
    }

    fn remove_with(&self, books: &[BookRow], request: impl FnOnce(&[PathBuf]) -> Result<(), trash::Error>) -> Result<(), String> {
        self.is_there()?;
        let files: Vec<PathBuf> = books.iter().map(|book| self.path_of(book)).filter(|file| can_move(file)).collect();
        let moved = if files.is_empty() { Ok(()) } else { request(&files) };
        // A request that fails can still move some of the files.
        let (left, gone): (Vec<&BookRow>, Vec<&BookRow>) = books.iter().partition(|book| self.path_of(book).try_exists().unwrap_or(true));
        self.is_there()?;
        self.db.transaction(|db| gone.iter().try_for_each(|book| db.delete_book(book.id))).map_err(|e| e.to_string())?;
        let Some(book) = left.first() else { return Ok(()) };
        let why = moved.map_or_else(|e| e.to_string(), |()| "the file is locked or not accessible".into());
        Err(format!("Could not move {} to the Trash: {why}", book.title))
    }

    /// Brings the books level with the files, which the user can move, rename and change outside the app.
    pub fn sync(&self, now: i64) -> Result<(), String> {
        let books = self.db.books().map_err(|e| e.to_string())?;
        let on_disk = self.on_disk();
        let Compared { lost, strays, mut homes } = compare(&books, &on_disk);
        let files: Vec<(&str, PathBuf)> = strays.iter().map(|path| (*path, self.path_from_rel(path))).collect();
        let found: Vec<(&str, Found)> = par_map(&files, |(path, file)| Some((*path, Found::read(file).ok()?)));
        let mut pairs = Vec::new();
        for book in &lost {
            let name = own_name(&book.path);
            for (path, file) in &found {
                let own = book.path == *path;
                if own || file.is_of(book, &name) {
                    // Of two copies of a book, the newer one had its file last.
                    pairs.push((Reverse((file.size == book.size, own, file.meta.title == book.title, file_name(path) == book.file_name(), book.id)), *path));
                }
            }
        }
        pairs.sort_unstable();
        let mut settled: FastSet<BookId> = FastSet::default();
        for (Reverse((.., id)), path) in pairs {
            if !homes.contains_key(path) && settled.insert(id) {
                homes.insert(path, id);
            }
        }

        let paths = self.new_paths(&lost, &homes)?;
        self.db
            .transaction(|db| {
                set_paths(db, &paths)?;
                found.iter().try_for_each(|(path, file)| record(db, path, file, homes.get(path).copied(), now).map(drop))
            })
            .map_err(|e| e.to_string())?;
        self.find_covers(&on_disk)?;
        self.count_words(&on_disk)
    }

    /// Gives each book that moved in the folder its new path, and finds the files that no book has. It reads no book, so it is quick.
    pub fn follow(&self) -> Result<Followed, String> {
        let books = self.db.book_files().map_err(|e| e.to_string())?;
        let on_disk = self.on_disk();
        let Compared { lost, strays, homes } = compare(&books, &on_disk);
        let paths = self.new_paths(&lost, &homes)?;
        self.db.transaction(|db| set_paths(db, &paths)).map_err(|e| e.to_string())?;
        // A file that changed at the path of its book is not new.
        let changed: FastSet<&str> = lost.iter().map(|b| b.path.as_str()).collect();
        let new = strays.into_iter().filter(|path| !changed.contains(path)).map(|path| self.path_from_rel(path)).collect();
        Ok(Followed { moved: !paths.is_empty(), new })
    }

    fn on_disk(&self) -> FastMap<String, u64> {
        self.files().iter().map(|file| (self.relative(file), size_of(file))).collect()
    }

    fn new_paths(&self, lost: &[&BookRow], homes: &FastMap<&str, BookId>) -> Result<Vec<(BookId, String)>, String> {
        let settled: FastSet<BookId> = homes.values().copied().collect();
        let mut paths: Vec<(BookId, String)> = homes.iter().map(|(path, id)| (*id, path.to_string())).collect();
        for book in lost.iter().filter(|b| !settled.contains(&b.id) && homes.contains_key(b.path.as_str())) {
            // The file of a different book is at the path of this one now.
            let path = self.path_of(book);
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            paths.push((book.id, self.relative(&self.free_path(&self.paths()?, &self.root.join(book.shelf()), &stem, &book.format, None))));
        }
        Ok(paths)
    }

    fn path_from_rel(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.root.clone(), |path, part| path.join(part))
    }

    fn count_words(&self, on_disk: &FastMap<String, u64>) -> Result<(), String> {
        if self.db.setting("words-counted").is_some() {
            return Ok(());
        }
        let missing: Vec<(BookId, PathBuf)> = self
            .db
            .books_without_words()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|(_, path)| on_disk.contains_key(path))
            .map(|(id, path)| (id, self.path_from_rel(&path)))
            .collect();
        let counts: Vec<(BookId, usize)> = par_map(&missing, |(id, path)| book::open(path).ok().map(|p| (*id, p.words())));
        self.db
            .transaction(|db| {
                for &(id, words) in &counts {
                    db.set_words(id, words)?;
                }
                // A book that could not be read gets another try at the next start.
                if counts.len() < missing.len() {
                    return Ok(());
                }
                db.set_setting("words-counted", "1")
            })
            .map_err(|e| e.to_string())
    }

    fn find_covers(&self, on_disk: &FastMap<String, u64>) -> Result<(), String> {
        if self.db.setting("cover-rules").as_deref() == Some(COVER_RULES) {
            return Ok(());
        }
        let missing: Vec<(BookId, PathBuf)> = self
            .db
            .books_without_cover()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|(_, path)| on_disk.contains_key(path))
            .map(|(id, path)| (id, self.path_from_rel(&path)))
            .collect();
        let read: Vec<(BookId, Option<Vec<u8>>)> = par_map(&missing, |(id, path)| {
            let parsed = book::open(path).ok()?;
            Some((*id, parsed.cover.as_deref().and_then(thumbnail)))
        });
        self.db
            .transaction(|db| {
                for (id, cover) in &read {
                    if let Some(cover) = cover {
                        db.set_cover(*id, cover)?;
                    }
                }
                if read.len() < missing.len() {
                    return Ok(());
                }
                db.set_setting("cover-rules", COVER_RULES)
            })
            .map_err(|e| e.to_string())
    }

    pub(crate) fn files(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut dirs = Vec::new();
        for entry in fs::read_dir(&self.root).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                if !entry.file_name().to_string_lossy().starts_with('.') {
                    dirs.push(path);
                }
            } else if kind.is_file() && book::format_of(&path).is_some() {
                out.push(path);
            }
        }
        for dir in dirs {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.file_type().is_ok_and(|k| k.is_file()) {
                    let path = entry.path();
                    if book::format_of(&path).is_some() {
                        out.push(path);
                    }
                }
            }
        }
        out
    }
}

/// Finder moves none of the files in a request if one of them is locked, which is the flag UF_IMMUTABLE (2).
fn can_move(file: &Path) -> bool {
    #[cfg(target_os = "macos")]
    let locked = fs::metadata(file).is_ok_and(|m| std::os::macos::fs::MetadataExt::st_flags(&m) & 2 != 0);
    #[cfg(not(target_os = "macos"))]
    let locked = false;
    file.exists() && !locked
}

fn is_there(root: &Path) -> Result<(), String> {
    if root.join(DB_NAME).exists() {
        return Ok(());
    }
    Err(format!("Ribbon cannot find the library at {}. Put the folder back, or quit Ribbon and open it again to choose where the folder is now.", root.display()))
}

struct Compared<'a> {
    lost: Vec<&'a BookRow>,
    strays: Vec<&'a str>,
    /// The new path of each book that only moved.
    homes: FastMap<&'a str, BookId>,
}

fn compare<'a>(books: &'a [BookRow], on_disk: &'a FastMap<String, u64>) -> Compared<'a> {
    // A file with a different size can be a new edition, or the file of a different book.
    let (kept, mut lost): (Vec<&BookRow>, Vec<&BookRow>) = books.iter().partition(|b| on_disk.get(&b.path) == Some(&b.size));
    lost.sort_by_key(|b| b.id);
    let kept: FastSet<&str> = kept.iter().map(|b| b.path.as_str()).collect();
    let mut strays: Vec<&str> = on_disk.keys().map(String::as_str).filter(|path| !kept.contains(path) && !book::is_mac_shadow(file_name(path))).collect();
    strays.sort_unstable();

    // A file that only moved keeps its name and its size, so there is no need to read it.
    let mut moved: FastMap<(&str, u64), VecDeque<&str>> = FastMap::default();
    for &path in &strays {
        moved.entry((file_name(path), on_disk[path])).or_default().push_back(path);
    }
    let mut homes: FastMap<&str, BookId> = FastMap::default();
    lost.retain(|book| {
        let path = moved.get_mut(&(book.file_name(), book.size)).and_then(VecDeque::pop_front);
        homes.extend(path.map(|path| (path, book.id)));
        path.is_none()
    });
    strays.retain(|path| !homes.contains_key(path));
    Compared { lost, strays, homes }
}

/// Two books can exchange their paths, and a path belongs to one book only.
fn set_paths(db: &Db, paths: &[(BookId, String)]) -> rusqlite::Result<()> {
    for (id, _) in paths {
        db.set_path(*id, &format!("/{id}"))?;
    }
    paths.iter().try_for_each(|(id, path)| db.set_path(*id, path))
}

/// Reads items on all cores and leaves out those that give nothing. A parser can panic on a damaged file: that drops only its own item.
pub fn par_map<T: Sync, U: Send>(items: &[T], f: impl Fn(&T) -> Option<U> + Sync) -> Vec<U> {
    let f = |item: &T| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(item))).ok().flatten();
    if items.len() <= 1 {
        return items.iter().filter_map(f).collect();
    }
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(items.len()).min(8);
    let chunk = items.len().div_ceil(threads);
    std::thread::scope(|scope| {
        let handles: Vec<_> = items.chunks(chunk).map(|part| scope.spawn(|| part.iter().filter_map(&f).collect::<Vec<_>>())).collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

/// What the library keeps of a book file. The text, the fonts and the full cover go away as soon as the file is read.
struct Found {
    format: &'static str,
    size: u64,
    words: usize,
    /// The file name that Ribbon gives to it, folded.
    name: String,
    meta: Meta,
    cover: Option<Vec<u8>>,
}

impl Found {
    fn read(file: &Path) -> Result<Found, String> {
        let book = book::open(file)?;
        Ok(Found {
            format: book::format_of(file).unwrap_or_default(),
            size: size_of(file),
            words: book.words(),
            name: backup::fold(&file_stem(&book.meta)),
            cover: book.cover.as_deref().and_then(thumbnail),
            meta: book.meta,
        })
    }

    /// If this is the file of the book, or a different edition of it. A file name with no author is too general to find an edition.
    fn is_of(&self, book: &BookRow, name: &str) -> bool {
        // The user can change the title, and a new version of Ribbon can count the words a little differently.
        let same_text = || book.title == self.meta.title || book.words.unwrap_or(0).abs_diff(self.words as u64) <= self.words as u64 / 20;
        let same_work = || !self.meta.author.is_empty() && ((&book.title, &book.author) == (&self.meta.title, &self.meta.author) || self.name == name);
        book.format == self.format && (book.size == self.size && same_text() || same_work())
    }
}

/// The name of the file of a book, as Ribbon gives it to a new file at this time.
fn own_name(path: &str) -> String {
    let name = file_name(path);
    backup::fold(&clean(name.rsplit_once('.').map_or(name, |(stem, _)| stem)))
}

/// A book that lost its file gets this one and keeps its row, with the highlights and the place.
fn record(db: &Db, path: &str, found: &Found, lost: Option<BookId>, now: i64) -> rusqlite::Result<BookId> {
    let (about, cover) = ((found.size, found.words), found.cover.as_deref());
    match lost {
        Some(id) => db.set_file(id, path, about, cover).map(|()| id),
        None => db.add_book(path, found.format, &found.meta, about, cover, now),
    }
}

fn size_of(file: &Path) -> u64 {
    fs::metadata(file).map_or(0, |m| m.len())
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn file_stem(meta: &Meta) -> String {
    let stem = if meta.author.is_empty() { meta.title.clone() } else { format!("{}, {}", meta.title, meta.author) };
    clean(&stem)
}

/// A name for a file or a folder that macOS, Windows and Linux accept, because a backup can go to a different system.
fn clean(name: &str) -> String {
    let cleaned: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '?' | '*' | '"' | '<' | '>' | '|') || c.is_control() { ' ' } else { c }).collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ").replace(" ,", ",");
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    // A name can have 255 bytes, and the number and the extension come after it.
    let cleaned: String = cleaned.char_indices().take(120).take_while(|(at, c)| at + c.len_utf8() <= 240).map(|(_, c)| c).collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if cleaned.is_empty() { "Untitled".into() } else { cleaned.to_string() }
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    matches!((fs::read(a), fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

const COVER_HEIGHT: u32 = 720;

pub fn thumbnail(bytes: &[u8]) -> Option<Vec<u8>> {
    if is_thumbnail(bytes) {
        return Some(bytes.to_vec());
    }
    let mut image = image::load_from_memory(bytes).ok()?;
    if image.color().has_alpha() {
        // A JPEG has no transparency, and the hidden colour of a clear pixel is often black.
        let mut ground = image::RgbaImage::from_pixel(image.width(), image.height(), image::Rgba([255; 4]));
        image::imageops::overlay(&mut ground, &image.to_rgba8(), 0, 0);
        image = ground.into();
    }
    let small = if image.height() > COVER_HEIGHT {
        image.resize(COVER_HEIGHT * 2, COVER_HEIGHT, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    let mut out = io::Cursor::new(Vec::new());
    small.to_rgb8().write_to(&mut out, image::ImageFormat::Jpeg).ok()?;
    Some(out.into_inner())
}

fn is_thumbnail(bytes: &[u8]) -> bool {
    bytes.len() <= 256 * 1024
        && image::ImageReader::new(io::Cursor::new(bytes))
            .with_guessed_format()
            .is_ok_and(|reader| reader.format() == Some(image::ImageFormat::Jpeg) && reader.into_dimensions().is_ok_and(|(w, h)| w > 0 && h > 0 && h <= COVER_HEIGHT && w <= COVER_HEIGHT * 2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    const FB2: &str = "<FictionBook><description><title-info><book-title>Heart of Darkness</book-title><author><first-name>Joseph</first-name><last-name>Conrad</last-name></author></title-info></description><body><section><p>The Nellie.</p></section></body></FictionBook>";

    /// A folder that goes away at the end of its test.
    pub(super) struct Scratch(PathBuf);

    impl std::ops::Deref for Scratch {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(super) fn scratch(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("ribbon-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn library(name: &str) -> (Scratch, Library, PathBuf) {
        let dir = scratch(name);
        let source = dir.join("download.fb2");
        fs::write(&source, FB2).unwrap();
        let lib = Library::open(&dir.join("Books")).unwrap();
        (dir, lib, source)
    }

    #[test]
    fn adding_copies_the_file_and_keeps_the_original() {
        let (_dir, lib, source) = library("add");
        lib.add(&source, "", 10).unwrap();
        fs::write(&source, FB2.replace("Nellie", "Roi des Belges")).unwrap();
        lib.add(&source, "", 11).unwrap();
        assert!(source.exists());
        let books = lib.db.books().unwrap();
        assert_eq!(books[0].path, "Heart of Darkness, Joseph Conrad.fb2");
        assert_eq!(books[1].path, "Heart of Darkness, Joseph Conrad 2.fb2");
        assert!(lib.path_of(&books[1]).exists());
        assert!(lib.root.join(DB_NAME).exists());
    }

    #[test]
    fn a_book_that_is_in_the_library_is_not_added_again() {
        let (_dir, lib, source) = library("twice");
        lib.add(&source, "Sea", 10).unwrap();
        let own = lib.path_of(&lib.db.books().unwrap()[0]);
        assert!(lib.add(&source, "", 11).is_err() && lib.add(&own, "", 11).is_err());
        assert_eq!((lib.db.books().unwrap().len(), lib.files().len()), (1, 1));

        let saved = lib.root.join("saved.fb2");
        fs::write(&saved, FB2.replace("Heart of Darkness", "Lord Jim")).unwrap();
        let id = lib.add(&saved, "Sea", 12).unwrap();
        lib.sync(13).unwrap();
        let books = lib.db.books().unwrap();
        assert_eq!((books.len(), lib.files().len()), (2, 2));
        assert!(books.iter().any(|b| b.id == id && b.path == "saved.fb2"));
    }

    #[test]
    fn a_book_that_lost_its_file_gets_it_back() {
        let (_dir, lib, source) = library("lost");
        let file = |name: &str, text: &str| {
            let file = source.with_file_name(name);
            fs::write(&file, text).unwrap();
            file
        };
        let other = file("other.fb2", &FB2.replace("Nellie", "Roi des Belges"));
        let ids = [lib.add(&source, "Sea", 10).unwrap(), lib.add(&other, "Sea", 11).unwrap()];
        let book = |id| lib.db.books().unwrap().into_iter().find(|b| b.id == id).unwrap();
        lib.db.set_rating(ids[1], 4).unwrap();
        for id in ids {
            fs::remove_file(lib.path_of(&book(id))).unwrap();
        }

        assert_eq!(lib.add(&other, "", 12), Ok(ids[1]), "the size tells two books with one name apart");
        assert_eq!((book(ids[1]).rating, book(ids[1]).shelf()), (4, "Sea"));
        let longer = file("longer.fb2", &FB2.replace("Nellie", "Nellie, a cruising yawl"));
        assert_eq!(lib.add(&longer, "Moor", 13), Ok(ids[0]), "a new edition has the same name");
        assert_eq!(book(ids[0]).path, "Moor/Heart of Darkness, Joseph Conrad.fb2");
        assert_eq!((lib.db.books().unwrap().len(), lib.files().len()), (2, 2));

        fs::remove_file(lib.path_of(&book(ids[0]))).unwrap();
        lib.shelve(&[book(ids[1])], "Moor").unwrap();
        assert_eq!(book(ids[1]).path, "Moor/Heart of Darkness, Joseph Conrad 2.fb2", "a lost book keeps its path");
    }

    #[test]
    fn a_lost_book_gets_only_its_own_file() {
        let (_dir, lib, source) = library("own");
        let write = |path: PathBuf, text: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            path
        };
        let bare = |text: &str| format!("<FictionBook><body><section><p>{text}</p></section></body></FictionBook>");
        for (path, text) in [("x.fb2", FB2), ("x 2.fb2", FB2), ("Sea/book.fb2", &bare("One."))] {
            write(lib.root.join(path), text);
        }
        lib.sync(10).unwrap();
        let id_at = |path: &str| lib.db.books().unwrap().iter().find(|b| b.path == path).map(|b| b.id);
        let (copy, book) = (id_at("x.fb2").unwrap(), id_at("Sea/book.fb2").unwrap());
        lib.db.set_meta(copy, &Meta { title: "My title".into(), ..Meta::default() }).unwrap();
        fs::remove_file(lib.root.join("x.fb2")).unwrap();
        fs::remove_file(lib.root.join("Sea/book.fb2")).unwrap();

        assert_eq!(lib.add(&source, "", 11), Ok(copy), "the other copy and a new title do not hide the lost book");
        assert!(lib.add(&source, "", 12).is_err());

        let outside = write(source.with_file_name("book.fb2"), &bare("A different book."));
        assert_ne!(lib.add(&outside, "Sea", 13), Ok(book));
        let inside = write(lib.root.join("Moor/book.fb2"), &FB2.replace("Heart of Darkness", "Lord Jim"));
        assert_ne!(lib.add(&inside, "", 14), Ok(book));
        assert_eq!((id_at("Sea/book.fb2"), lib.files().len()), (Some(book), 4));
    }

    #[test]
    fn a_new_edition_finds_its_lost_book_by_the_title_or_by_the_file_name() {
        let (_dir, lib, source) = library("editions");
        let jim = FB2.replace("Heart of Darkness", "Lord Jim");
        fs::write(lib.root.join("saved.fb2"), FB2).unwrap();
        let heart = lib.add(&lib.root.join("saved.fb2"), "", 10).unwrap();
        fs::write(&source, &jim).unwrap();
        let named = lib.add(&source, "", 11).unwrap();
        lib.db.set_meta(named, &Meta { title: "My title".into(), ..Meta::default() }).unwrap();
        fs::write(lib.root.join("saved.fb2"), jim.replace("Lord Jim", "Nostromo")).unwrap();
        assert_eq!(lib.add(&lib.root.join("saved.fb2"), "", 12), Err(KNOWN.into()), "the file of a book can change");

        for (id, text) in [(heart, FB2), (named, jim.as_str())] {
            for file in lib.files() {
                fs::remove_file(file).unwrap();
            }
            fs::write(&source, text.replace("The Nellie.", "The Nellie, a cruising yawl, swung to her anchor.")).unwrap();
            assert_eq!(lib.add(&source, "", 13), Ok(id));
        }
    }

    #[test]
    fn a_move_of_many_books_stops_at_the_first_that_fails() {
        let (_dir, lib, _) = library("many");
        for (shelf, text) in [("A", "One."), ("B", "Two."), ("C", "Three."), ("D", "Four.")] {
            fs::create_dir_all(lib.root.join(shelf)).unwrap();
            fs::write(lib.root.join(shelf).join("x.fb2"), FB2.replace("The Nellie.", text)).unwrap();
        }
        lib.sync(10).unwrap();
        let books = || {
            let mut books = lib.db.books().unwrap();
            books.sort_by_key(|b| b.id);
            books
        };
        let paths = || books().into_iter().map(|b| b.path).collect::<Vec<_>>();
        assert_eq!(paths(), ["A/x.fb2", "B/x.fb2", "C/x.fb2", "D/x.fb2"]);
        fs::remove_file(lib.root.join("C/x.fb2")).unwrap();
        assert!(lib.shelve(&books(), "Sea").is_err());
        assert_eq!(paths(), ["Sea/x.fb2", "Sea/x 2.fb2", "C/x.fb2", "D/x.fb2"]);

        lib.db.conn.execute_batch("CREATE TRIGGER full BEFORE UPDATE OF path ON books BEGIN SELECT RAISE(ABORT, 'full'); END").unwrap();
        assert!(lib.shelve(&books()[3..], "Sea").is_err());
        assert_eq!(paths()[3], "D/x.fb2");
        assert!(lib.root.join("D/x.fb2").exists() && !lib.root.join("Sea/x 3.fb2").exists(), "the file goes back");
    }

    #[test]
    fn a_book_that_cannot_be_recorded_leaves_nothing() {
        let (_dir, lib, source) = library("tags");
        fs::write(&source, FB2.replace("<book-title>", "<genre>sea</genre><book-title>")).unwrap();
        assert!(!book::open(&source).unwrap().meta.tags.is_empty());
        lib.db.conn.execute_batch("CREATE TRIGGER full BEFORE INSERT ON tags BEGIN SELECT RAISE(ABORT, 'full'); END").unwrap();
        assert!(lib.add(&source, "", 10).is_err());
        assert!(lib.db.books().unwrap().is_empty() && lib.files().is_empty());
    }

    #[test]
    fn a_shelf_keeps_the_name_that_its_folder_has() {
        let (_dir, lib, source) = library("names");
        for shelf in ["Martin Luther King Jr.", "Two  spaces", "Fiction", "Cafe\u{301}"] {
            fs::create_dir_all(lib.root.join(shelf)).unwrap();
        }
        lib.add(&source, "Two  spaces", 10).unwrap();
        let shelf_of = |shelf: &str| {
            lib.add_shelf(shelf).unwrap();
            lib.shelve(&lib.db.books().unwrap(), shelf).unwrap();
            lib.db.books().unwrap()[0].path.clone()
        };
        assert_eq!(lib.db.books().unwrap()[0].shelf(), "Two  spaces");
        // Windows removes the point at the end of a folder name.
        let king = if cfg!(windows) { "Martin Luther King Jr" } else { "Martin Luther King Jr." };
        assert_eq!(shelf_of("Martin Luther King Jr."), format!("{king}/Heart of Darkness, Joseph Conrad.fb2"));
        if lib.root.join("fiction").exists() {
            assert_eq!(shelf_of("two  spaces"), "Two  spaces/Heart of Darkness, Joseph Conrad.fb2");
            assert_eq!(shelf_of("fiction"), "Fiction/Heart of Darkness, Joseph Conrad.fb2");
            assert_eq!(shelf_of("Fiction"), "Fiction/Heart of Darkness, Joseph Conrad.fb2");
        }
        if lib.root.join("caf\u{e9}").exists() {
            assert_eq!(shelf_of("caf\u{e9}"), "Cafe\u{301}/Heart of Darkness, Joseph Conrad.fb2");
        }
        assert_eq!(lib.shelves().len(), 4);
    }

    #[test]
    fn a_shelf_is_a_folder() {
        let (_dir, lib, source) = library("shelf");
        lib.add(&source, "", 10).unwrap();
        lib.add_shelf("Sea stories").unwrap();
        lib.shelve(&lib.db.books().unwrap(), "Sea stories").unwrap();
        let book = lib.db.books().unwrap().remove(0);
        assert_eq!(book.shelf(), "Sea stories");
        assert!(lib.root.join("Sea stories").join("Heart of Darkness, Joseph Conrad.fb2").exists());
        // Windows can give the same creation time to two folders made one after the other.
        std::thread::sleep(std::time::Duration::from_millis(50));
        lib.add_shelf("Arctic").unwrap();
        assert_eq!(lib.shelves(), ["Sea stories", "Arctic"]);
    }

    #[test]
    fn sync_follows_files_moved_or_dropped_in_outside_the_app() {
        let (_dir, lib, source) = library("sync");
        let id = lib.add(&source, "", 10).unwrap();
        fs::create_dir_all(lib.root.join("Moved")).unwrap();
        fs::rename(lib.root.join("Heart of Darkness, Joseph Conrad.fb2"), lib.root.join("Moved").join("Heart of Darkness, Joseph Conrad.fb2")).unwrap();
        fs::copy(&source, lib.root.join("new.fb2")).unwrap();
        fs::copy(&source, lib.root.join(".hack.fb2")).unwrap();
        fs::write(lib.root.join("._new.fb2"), FB2).unwrap();
        lib.sync(20).unwrap();
        let books = lib.db.books().unwrap();
        assert_eq!(books.len(), 3);
        let moved = books.iter().find(|b| b.id == id).unwrap();
        assert_eq!(moved.path, "Moved/Heart of Darkness, Joseph Conrad.fb2");
        assert!(books.iter().any(|b| b.path == "new.fb2"));
    }

    #[test]
    fn sync_gives_each_file_to_its_own_book() {
        let (_dir, lib, _) = library("homes");
        let bare = |text: &str| format!("<FictionBook><body><section><p>{text}</p></section></body></FictionBook>");
        let heart = FB2.to_string();
        for (path, text) in [("A/1.fb2", bare("One.")), ("B/1.fb2", bare("The second book.")), ("C/x.fb2", heart), ("D/2.fb2", bare("A third book of six words.")), ("E/2.fb2", bare("Four."))] {
            fs::create_dir_all(lib.root.join(path).parent().unwrap()).unwrap();
            fs::write(lib.root.join(path), text).unwrap();
        }
        let id_at = |path: &str| lib.db.books().unwrap().iter().find(|b| b.path == path).map(|b| b.id);
        let go = |from: &str, to: &str| fs::rename(lib.root.join(from), lib.root.join(to)).unwrap();
        lib.sync(10).unwrap();
        let [one, two, heart, third, fourth] = ["A/1.fb2", "B/1.fb2", "C/x.fb2", "D/2.fb2", "E/2.fb2"].map(|path| id_at(path).unwrap());

        lib.db.set_meta(heart, &Meta { title: "My title".into(), ..Meta::default() }).unwrap();
        go("C/x.fb2", "C/Heart.fb2");
        lib.sync(11).unwrap();
        assert_eq!((id_at("C/Heart.fb2"), lib.db.books().unwrap().len()), (Some(heart), 5), "a file gets a new name");

        go("B", "Z");
        go("A", "B");
        lib.sync(12).unwrap();
        assert_eq!((id_at("B/1.fb2"), id_at("Z/1.fb2")), (Some(one), Some(two)), "a shelf gets the name of another shelf");
        go("B", "Y");
        go("Z", "B");
        go("Y", "Z");
        lib.sync(13).unwrap();
        assert_eq!((id_at("Z/1.fb2"), id_at("B/1.fb2")), (Some(one), Some(two)), "two shelves exchange their names");

        go("D/2.fb2", "E/2.fb2");
        lib.sync(14).unwrap();
        assert_eq!((id_at("E/2.fb2"), id_at("E/2 2.fb2")), (Some(third), Some(fourth)), "a file replaces the file of a different book");

        fs::remove_file(lib.root.join("E/2.fb2")).unwrap();
        fs::write(lib.root.join("C/2.fb2"), bare("Something else.")).unwrap();
        lib.sync(15).unwrap();
        assert_eq!((id_at("E/2.fb2"), lib.db.books().unwrap().len()), (Some(third), 6), "a different book can have the same file name");
    }

    #[test]
    fn follow_moves_books_and_does_not_take_a_changed_file_for_a_new_one() {
        let (_dir, lib, _) = library("follow");
        for (path, text) in [("A/1.fb2", "One."), ("B/1.fb2", "The second book.")] {
            fs::create_dir_all(lib.root.join(path).parent().unwrap()).unwrap();
            fs::write(lib.root.join(path), FB2.replace("The Nellie.", text)).unwrap();
        }
        lib.sync(10).unwrap();
        let id_at = |path: &str| lib.db.books().unwrap().iter().find(|b| b.path == path).map(|b| b.id);
        let (one, two) = (id_at("A/1.fb2"), id_at("B/1.fb2"));
        let look = || lib.follow().map(|found| (found.moved, found.new)).unwrap();
        for (from, to) in [("A", "C"), ("B", "A"), ("C", "B")] {
            fs::rename(lib.root.join(from), lib.root.join(to)).unwrap();
        }
        assert_eq!(look(), (true, vec![]));
        assert_eq!((id_at("B/1.fb2"), id_at("A/1.fb2")), (one, two), "two shelves exchange their names");
        fs::write(lib.root.join("A/1.fb2"), FB2.replace("Nellie", "Nellie, a cruising yawl")).unwrap();
        fs::write(lib.root.join("new.fb2"), FB2).unwrap();
        assert_eq!(look(), (false, vec![lib.root.join("new.fb2")]));
    }

    #[test]
    fn two_books_of_one_size_keep_their_own_files() {
        let (_dir, lib, source) = library("volumes");
        let volume = |n: u8| FB2.replace("Heart of Darkness", &format!("Volume {n}"));
        for (name, n) in [("a.fb2", 1), ("b.fb2", 2), ("c.fb2", 2)] {
            fs::write(lib.root.join(name), volume(n)).unwrap();
        }
        let id_at = |path: &str| lib.db.books().unwrap().iter().find(|b| b.path == path).map(|b| b.id);
        let go = |from: &str, to: &str| fs::rename(lib.root.join(from), lib.root.join(to)).unwrap();
        lib.sync(10).unwrap();
        let [first, second, copy] = ["a.fb2", "b.fb2", "c.fb2"].map(|path| id_at(path).unwrap());

        for ([a, b], [c, d]) in [(["a.fb2", "b.fb2"], ["z.fb2", "y.fb2"]), (["z.fb2", "y.fb2"], ["d.fb2", "e.fb2"])] {
            go(a, c);
            go(b, d);
            lib.sync(11).unwrap();
            assert_eq!((id_at(c), id_at(d)), (Some(first), Some(second)), "two files get new names");
        }

        fs::remove_file(lib.root.join("e.fb2")).unwrap();
        lib.sync(12).unwrap();
        go("c.fb2", "x.fb2");
        lib.sync(13).unwrap();
        assert_eq!((id_at("x.fb2"), id_at("e.fb2")), (Some(copy), Some(second)), "the copy that had a file keeps it");

        fs::remove_file(lib.root.join("d.fb2")).unwrap();
        fs::write(&source, volume(1)).unwrap();
        assert_eq!(lib.add(&source, "", 14), Ok(first));
    }

    #[test]
    fn a_file_that_changes_on_the_disk_is_read_again() {
        let (_dir, lib, source) = library("edition");
        let id = lib.add(&source, "", 10).unwrap();
        lib.db.set_meta(id, &Meta { title: "My title".into(), ..Meta::default() }).unwrap();
        let book = || lib.db.books().unwrap().remove(0);
        let edition = FB2.replace("The Nellie.", "The Nellie, a cruising yawl, swung to her anchor.");
        fs::write(lib.path_of(&book()), &edition).unwrap();
        lib.sync(11).unwrap();
        assert_eq!((book().size, book().words, book().title.as_str()), (edition.len() as u64, Some(9), "My title"));

        fs::write(lib.path_of(&book()), [0xff; 8]).unwrap();
        lib.sync(12).unwrap();
        assert_eq!((lib.db.books().unwrap().len(), book().id, book().words), (1, id, Some(9)));
    }

    #[test]
    fn a_failed_request_removes_only_the_books_whose_file_is_gone() {
        let (_dir, lib, source) = library("remove-some");
        for now in 0..4 {
            fs::write(&source, FB2.replace("The Nellie.", &format!("The Nellie {now}."))).unwrap();
            lib.add(&source, "", now).unwrap();
        }
        let request = |files: &[PathBuf]| {
            for file in [&files[0], &files[1], &files[3]] {
                fs::remove_file(file).unwrap();
            }
            Err(trash::Error::TargetedRoot)
        };
        lib.remove_with(&lib.db.books().unwrap(), request).unwrap_err();
        let left: Vec<String> = lib.db.books().unwrap().into_iter().map(|book| book.path).collect();
        assert_eq!(left, ["Heart of Darkness, Joseph Conrad 3.fb2"]);
    }

    // Windows does not move a folder that has an open file.
    #[cfg(unix)]
    #[test]
    fn a_library_that_is_not_there_keeps_its_books() {
        let (_dir, lib, source) = library("remove-gone");
        lib.add(&source, "", 10).unwrap();
        let away = lib.root.with_extension("away");
        lib.remove_with(&lib.db.books().unwrap(), |_| Ok(fs::rename(&lib.root, &away).unwrap())).unwrap_err();
        assert_eq!(lib.db.books().unwrap().len(), 1);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_locked_file_does_not_stop_the_other_books() {
        let (_dir, lib, source) = library("remove-locked");
        for now in 0..3 {
            fs::write(&source, FB2.replace("The Nellie.", &format!("The Nellie {now}."))).unwrap();
            lib.add(&source, "", now).unwrap();
        }
        let locked = lib.root.join("Heart of Darkness, Joseph Conrad 2.fb2");
        let lock = |flag: &str| assert!(std::process::Command::new("chflags").arg(flag).arg(&locked).status().unwrap().success());
        lock("uchg");
        let request = |files: &[PathBuf]| {
            files.iter().for_each(|file| fs::remove_file(file).unwrap());
            Ok(())
        };
        let removed = lib.remove_with(&lib.db.books().unwrap(), request);
        lock("nouchg");
        removed.unwrap_err();
        let left: Vec<String> = lib.db.books().unwrap().into_iter().map(|book| book.path).collect();
        assert_eq!(left, ["Heart of Darkness, Joseph Conrad 2.fb2"]);
    }

    #[test]
    fn file_names_drop_what_a_folder_cannot_hold() {
        let meta = Meta { title: "Either/Or: A Fragment".into(), author: "S. Kierkegaard".into(), ..Meta::default() };
        assert_eq!(file_stem(&meta), "Either Or A Fragment, S. Kierkegaard");
        let meta = Meta { title: "What Is \"Art\"?".into(), author: "<Leo> Tolstoy|*".into(), ..Meta::default() };
        assert_eq!(file_stem(&meta), "What Is Art, Leo Tolstoy");
        assert_eq!(own_name("Sea/What Is \"Art\"?, <Leo> Tolstoy|*.fb2"), backup::fold(&file_stem(&meta)));
        assert_eq!(clean(&"\u{6587}".repeat(130)), "\u{6587}".repeat(80));
        assert_eq!(clean("... ..."), "Untitled");
        assert_eq!(clean(". .hidden"), "hidden");
        assert_eq!(clean("../escaped"), "escaped");
    }

    #[test]
    fn shelve_stays_inside_the_library_and_sync_counts_moved_books() {
        let (_dir, lib, source) = library("inv");
        lib.add(&source, "", 10).unwrap();
        lib.shelve(&lib.db.books().unwrap(), "../escaped").unwrap();
        assert!(!lib.root.parent().unwrap().join("escaped").exists());
        assert_eq!(lib.db.books().unwrap()[0].shelf(), "escaped");

        let dir2 = scratch("sync-words");
        let lib2 = Library::open(&dir2).unwrap();
        let id2 = lib2.db.add_book("book.fb2", "fb2", &Meta { title: "T".into(), ..Meta::default() }, (FB2.len() as u64, 0), None, 100).unwrap();
        fs::create_dir_all(dir2.join("Shelf")).unwrap();
        fs::write(dir2.join("Shelf/book.fb2"), FB2).unwrap();
        lib2.sync(200).unwrap();
        let moved = lib2.db.books().unwrap().into_iter().find(|b| b.id == id2).unwrap();
        assert_eq!(moved.path, "Shelf/book.fb2");
        assert!(moved.words.is_some());
    }

    #[test]
    fn a_book_that_cannot_be_read_gets_another_try() {
        let dir = scratch("again");
        let lib = Library::open(&dir).unwrap();
        lib.db.add_book("book.fb2", "fb2", &Meta { title: "T".into(), ..Meta::default() }, (100, 0), None, 100).unwrap();
        fs::write(dir.join("book.fb2"), [0xff; 8]).unwrap();
        assert!(book::open(&dir.join("book.fb2")).is_err());
        lib.sync(200).unwrap();
        let mut picture = io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 3).write_to(&mut picture, image::ImageFormat::Jpeg).unwrap();
        let picture = base64::engine::general_purpose::STANDARD.encode(picture.get_ref());
        let text = FB2.replace("</title-info>", "<coverpage><image l:href=\"#c\"/></coverpage></title-info>").replace("</FictionBook>", &format!("<binary id=\"c\">{picture}</binary></FictionBook>"));
        fs::write(dir.join("book.fb2"), text).unwrap();
        lib.sync(300).unwrap();
        let book = lib.db.books().unwrap().remove(0);
        assert!(book.words.is_some() && book.has_cover);
        lib.sync(400).unwrap();
        assert_eq!((lib.db.setting("words-counted").as_deref(), lib.db.setting("cover-rules").as_deref()), (Some("1"), Some(COVER_RULES)));
    }

    #[test]
    fn thumbnail_keeps_compact_jpegs_and_shrinks_oversized_covers() {
        let mut small_jpg = Vec::new();
        image::RgbImage::from_pixel(200, 300, image::Rgb([10, 20, 30]))
            .write_to(&mut io::Cursor::new(&mut small_jpg), image::ImageFormat::Jpeg)
            .unwrap();
        assert_eq!(thumbnail(&small_jpg).as_deref(), Some(small_jpg.as_slice()));

        let mut tall_png = Vec::new();
        image::RgbImage::from_pixel(400, 1000, image::Rgb([40, 50, 60]))
            .write_to(&mut io::Cursor::new(&mut tall_png), image::ImageFormat::Png)
            .unwrap();
        let shrunk = thumbnail(&tall_png).unwrap();
        let (w, h) = image::ImageReader::new(io::Cursor::new(&shrunk)).with_guessed_format().unwrap().into_dimensions().unwrap();
        assert!(h <= COVER_HEIGHT && w > 0);
        assert_eq!(thumbnail(b"not an image"), None);
    }

    #[test]
    fn a_transparent_cover_gets_a_white_ground() {
        let mut cover = image::RgbaImage::new(400, 1000);
        for x in 100..300 {
            for y in 100..900 {
                cover.put_pixel(x, y, image::Rgba([200, 200, 200, 255]));
            }
        }
        let mut png = io::Cursor::new(Vec::new());
        cover.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let shown = image::load_from_memory(&thumbnail(png.get_ref()).unwrap()).unwrap().to_rgb8();
        assert!(shown.pixels().all(|p| p[0] > 180), "also not at the edge of the picture");
        assert!(shown.get_pixel(0, 0)[0] > 250);
    }
}
