pub mod backup;
pub mod db;
pub mod search;
pub mod text;

use crate::book::{self, Meta};
use crate::hash::{FastMap, FastSet};
use db::{BookId, BookRow, Db};
use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const DB_NAME: &str = "library.db";

const COVER_RULES: &str = "2";

pub struct Library {
    pub root: PathBuf,
    pub db: Db,
}

impl Library {
    pub fn open(root: &Path) -> Result<Library, String> {
        fs::create_dir_all(root).map_err(|e| format!("Could not make {}: {e}", root.display()))?;
        let db = Db::open(&root.join(DB_NAME)).map_err(|e| format!("Could not open {DB_NAME}: {e}"))?;
        Ok(Library { root: root.to_path_buf(), db })
    }

    pub fn add(&self, source: &Path, shelf: &str, now: i64) -> Result<BookId, String> {
        let format = book::format_of(source).ok_or("Ribbon opens EPUB, MOBI, AZW3 and FB2 files.")?;
        let parsed = book::open(source)?;
        let folder = if shelf.is_empty() { self.root.clone() } else { self.root.join(clean(shelf)) };
        fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let target = free_path(&folder, &file_stem(&parsed.meta), format);
        fs::copy(source, &target).map_err(|e| format!("Could not copy the book: {e}"))?;
        self.record(&target, format, &parsed, now).inspect_err(|_| drop(fs::remove_file(&target)))
    }

    fn record(&self, file: &Path, format: &str, parsed: &book::Book, now: i64) -> Result<BookId, String> {
        let size = fs::metadata(file).map(|m| m.len()).unwrap_or(0);
        let cover = parsed.cover.as_deref().and_then(thumbnail);
        self.db.add_book(&self.relative(file), format, &parsed.meta, (size, parsed.words()), cover.as_deref(), now).map_err(|e| e.to_string())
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
        shelves.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
        shelves.into_iter().map(|(_, name)| name).collect()
    }

    pub fn add_shelf(&self, name: &str) -> io::Result<()> {
        fs::create_dir_all(self.root.join(clean(name)))
    }

    pub fn shelve(&self, book: &BookRow, shelf: &str) -> Result<(), String> {
        let from = self.path_of(book);
        let folder = if shelf.is_empty() { self.root.clone() } else { self.root.join(clean(shelf)) };
        if from.parent() == Some(folder.as_path()) {
            return Ok(());
        }
        fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let stem = from.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let to = free_path(&folder, &stem, &book.format);
        fs::rename(&from, &to).map_err(|e| format!("Could not move {}: {e}", book.title))?;
        self.db.set_path(book.id, &self.relative(&to)).map_err(|e| e.to_string()).inspect_err(|_| drop(fs::rename(&to, &from)))
    }

    pub fn remove(&self, books: &[BookRow]) -> Result<(), String> {
        // On macOS each request starts a process and waits for Finder. All its paths go on one command line, which holds 1 MB.
        let at_once = if cfg!(target_os = "macos") { 100 } else { 1 };
        books.chunks(at_once).try_for_each(|some| self.remove_with(some, |files| trash::delete_all(files)))
    }

    fn remove_with(&self, books: &[BookRow], request: impl FnOnce(&[PathBuf]) -> Result<(), trash::Error>) -> Result<(), String> {
        let files: Vec<PathBuf> = books.iter().map(|book| self.path_of(book)).filter(|file| can_move(file)).collect();
        let moved = if files.is_empty() { Ok(()) } else { request(&files) };
        // A request that fails can still move some of the files.
        let (left, gone): (Vec<&BookRow>, Vec<&BookRow>) = books.iter().partition(|book| self.path_of(book).try_exists().unwrap_or(true));
        if !self.root.join(DB_NAME).exists() {
            return Err(format!("Ribbon cannot find the library at {}.", self.root.display()));
        }
        self.db.transaction(|db| gone.iter().try_for_each(|book| db.delete_book(book.id))).map_err(|e| e.to_string())?;
        let Some(book) = left.first() else { return Ok(()) };
        let why = moved.map_or_else(|e| e.to_string(), |()| "the file is locked or not accessible".into());
        Err(format!("Could not move {} to the Trash: {why}", book.title))
    }

    pub fn sync(&self, now: i64) -> Result<(), String> {
        let books = self.db.book_paths().map_err(|e| e.to_string())?;
        let disk_files = self.files();
        let mut on_disk: FastSet<String> = FastSet::with_capacity_and_hasher(disk_files.len(), Default::default());
        for f in &disk_files {
            on_disk.insert(self.relative(f));
        }
        let mut known: FastSet<&str> = FastSet::with_capacity_and_hasher(books.len(), Default::default());
        for (_, path) in &books {
            known.insert(path.as_str());
        }
        let mut strays: Vec<&String> = on_disk.iter().filter(|p| !known.contains(p.as_str())).collect();
        strays.sort();
        let mut by_name: FastMap<&str, VecDeque<usize>> = FastMap::with_capacity_and_hasher(strays.len(), Default::default());
        for (idx, p) in strays.iter().enumerate() {
            let name = p.rsplit('/').next().unwrap_or(p.as_str());
            by_name.entry(name).or_default().push_back(idx);
        }
        let mut matched = vec![false; strays.len()];
        let mut moves = Vec::new();
        for (id, path) in books.iter().filter(|(_, p)| !on_disk.contains(p)) {
            let name = path.rsplit('/').next().unwrap_or(path.as_str());
            if let Some(queue) = by_name.get_mut(name)
                && let Some(idx) = queue.pop_front()
            {
                matched[idx] = true;
                moves.push((*id, strays[idx]));
            }
        }
        if !moves.is_empty() {
            self.db
                .transaction(|db| {
                    for (id, path) in &moves {
                        db.set_path(*id, path)?;
                    }
                    Ok(())
                })
                .map_err(|e| e.to_string())?;
        }
        let to_add: Vec<(PathBuf, &'static str)> = strays
            .into_iter()
            .zip(matched)
            .filter_map(|(path, used)| {
                if used {
                    return None;
                }
                let file = path.split('/').fold(self.root.clone(), |p, part| p.join(part));
                let format = book::format_of(&file)?;
                Some((file, format))
            })
            .collect();
        if !to_add.is_empty() {
            let parsed = open_many(&to_add);
            self.db
                .transaction(|db| {
                    for (file, format, parsed, size, cover) in &parsed {
                        db.add_book(&self.relative(file), format, &parsed.meta, (*size, parsed.words()), cover.as_deref(), now)?;
                    }
                    Ok(())
                })
                .map_err(|e| e.to_string())?;
        }
        self.find_covers(&on_disk)?;
        self.count_words(&on_disk)
    }

    fn path_from_rel(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.root.clone(), |path, part| path.join(part))
    }

    fn count_words(&self, on_disk: &FastSet<String>) -> Result<(), String> {
        if self.db.setting("words-counted").is_some() {
            return Ok(());
        }
        let missing: Vec<(BookId, PathBuf)> = self
            .db
            .books_without_words()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|(_, path)| on_disk.contains(path))
            .map(|(id, path)| (id, self.path_from_rel(&path)))
            .collect();
        let counts: Vec<(BookId, usize)> = par_map(&missing, |(id, path)| book::open(path).ok().map(|p| (*id, p.words())));
        self.db
            .transaction(|db| {
                for (id, words) in counts {
                    db.set_words(id, words)?;
                }
                db.set_setting("words-counted", "1")
            })
            .map_err(|e| e.to_string())
    }

    fn find_covers(&self, on_disk: &FastSet<String>) -> Result<(), String> {
        if self.db.setting("cover-rules").as_deref() == Some(COVER_RULES) {
            return Ok(());
        }
        let missing: Vec<(BookId, PathBuf)> = self
            .db
            .books_without_cover()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|(_, path)| on_disk.contains(path))
            .map(|(id, path)| (id, self.path_from_rel(&path)))
            .collect();
        let found: Vec<(BookId, Vec<u8>)> = par_map(&missing, |(id, path)| {
            let cover = book::open(path).ok().and_then(|parsed| thumbnail(parsed.cover.as_deref()?))?;
            Some((*id, cover))
        });
        self.db
            .transaction(|db| {
                for (id, cover) in found {
                    db.set_cover(id, &cover)?;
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

fn par_map<T: Sync, U: Send>(items: &[T], f: impl Fn(&T) -> Option<U> + Sync) -> Vec<U> {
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

fn open_many(files: &[(PathBuf, &'static str)]) -> Vec<(PathBuf, &'static str, book::Book, u64, Option<Vec<u8>>)> {
    par_map(files, |(file, format)| {
        let parsed = book::open(file).ok()?;
        let size = fs::metadata(file).map(|m| m.len()).unwrap_or(0);
        let cover = parsed.cover.as_deref().and_then(thumbnail);
        Some((file.clone(), *format, parsed, size, cover))
    })
}

fn file_stem(meta: &Meta) -> String {
    let stem = if meta.author.is_empty() { meta.title.clone() } else { format!("{}, {}", meta.title, meta.author) };
    clean(&stem)
}

fn clean(name: &str) -> String {
    let cleaned: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '\0') || c.is_control() { ' ' } else { c }).collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let cleaned: String = cleaned.chars().take(120).collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if cleaned.is_empty() { "Untitled".into() } else { cleaned.to_string() }
}

fn free_path(folder: &Path, stem: &str, ext: &str) -> PathBuf {
    (1..)
        .map(|n| folder.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} {n}.{ext}") }))
        .find(|p| !p.exists())
        .unwrap_or_else(|| folder.join(format!("{stem}.{ext}")))
}

const COVER_HEIGHT: u32 = 720;

pub fn thumbnail(bytes: &[u8]) -> Option<Vec<u8>> {
    if is_thumbnail(bytes) {
        return Some(bytes.to_vec());
    }
    let image = image::load_from_memory(bytes).ok()?;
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

    const FB2: &str = "<FictionBook><description><title-info><book-title>Heart of Darkness</book-title><author><first-name>Joseph</first-name><last-name>Conrad</last-name></author></title-info></description><body><section><p>The Nellie.</p></section></body></FictionBook>";

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ribbon-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn library(name: &str) -> (Library, PathBuf) {
        let dir = scratch(name);
        let source = dir.join("download.fb2");
        fs::write(&source, FB2).unwrap();
        (Library::open(&dir.join("Books")).unwrap(), source)
    }

    #[test]
    fn adding_copies_the_file_and_keeps_the_original() {
        let (lib, source) = library("add");
        lib.add(&source, "", 10).unwrap();
        lib.add(&source, "", 11).unwrap();
        assert!(source.exists());
        let books = lib.db.books().unwrap();
        assert_eq!(books[0].path, "Heart of Darkness, Joseph Conrad.fb2");
        assert_eq!(books[1].path, "Heart of Darkness, Joseph Conrad 2.fb2");
        assert!(lib.path_of(&books[1]).exists());
        assert!(lib.root.join(DB_NAME).exists());
    }

    #[test]
    fn a_shelf_is_a_folder() {
        let (lib, source) = library("shelf");
        lib.add(&source, "", 10).unwrap();
        lib.add_shelf("Sea stories").unwrap();
        let book = lib.db.books().unwrap().remove(0);
        lib.shelve(&book, "Sea stories").unwrap();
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
        let (lib, source) = library("sync");
        let id = lib.add(&source, "", 10).unwrap();
        fs::create_dir_all(lib.root.join("Moved")).unwrap();
        fs::rename(lib.root.join("Heart of Darkness, Joseph Conrad.fb2"), lib.root.join("Moved").join("Heart of Darkness, Joseph Conrad.fb2")).unwrap();
        fs::copy(&source, lib.root.join("new.fb2")).unwrap();
        lib.sync(20).unwrap();
        let books = lib.db.books().unwrap();
        assert_eq!(books.len(), 2);
        let moved = books.iter().find(|b| b.id == id).unwrap();
        assert_eq!(moved.path, "Moved/Heart of Darkness, Joseph Conrad.fb2");
        assert!(books.iter().any(|b| b.path == "new.fb2"));
    }

    #[test]
    fn a_failed_request_removes_only_the_books_whose_file_is_gone() {
        let (lib, source) = library("remove-some");
        for now in 0..4 {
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

    #[test]
    fn a_library_that_is_not_there_keeps_its_books() {
        let (lib, source) = library("remove-gone");
        lib.add(&source, "", 10).unwrap();
        let lib = Library { root: lib.root.join("disconnected"), ..lib };
        lib.remove_with(&lib.db.books().unwrap(), |_| Ok(())).unwrap_err();
        assert_eq!(lib.db.books().unwrap().len(), 1);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_locked_file_does_not_stop_the_other_books() {
        let (lib, source) = library("remove-locked");
        for now in 0..3 {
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
        assert_eq!(clean("... ..."), "Untitled");
        assert_eq!(clean(". .hidden"), "hidden");
        assert_eq!(clean("../escaped"), "escaped");
    }

    #[test]
    fn shelve_stays_inside_the_library_and_sync_counts_moved_books() {
        let (lib, source) = library("inv");
        lib.add(&source, "", 10).unwrap();
        let book = lib.db.books().unwrap().remove(0);
        lib.shelve(&book, "../escaped").unwrap();
        assert!(!lib.root.parent().unwrap().join("escaped").exists());
        assert_eq!(lib.db.books().unwrap()[0].shelf(), "escaped");

        let dir2 = scratch("sync-words");
        let lib2 = Library::open(&dir2).unwrap();
        let id2 = lib2.db.add_book("book.fb2", "fb2", &Meta { title: "T".into(), ..Meta::default() }, (100, 0), None, 100).unwrap();
        fs::create_dir_all(dir2.join("Shelf")).unwrap();
        fs::write(dir2.join("Shelf/book.fb2"), FB2).unwrap();
        lib2.sync(200).unwrap();
        let moved = lib2.db.books().unwrap().into_iter().find(|b| b.id == id2).unwrap();
        assert_eq!(moved.path, "Shelf/book.fb2");
        assert!(moved.words.is_some());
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
}
