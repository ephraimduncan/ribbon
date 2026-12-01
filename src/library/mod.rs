//! The library: a folder of book files with `library.db` beside them. A shelf is a subfolder.

pub mod backup;
pub mod db;
pub mod search;

use crate::book::{self, Meta};
use db::{BookId, BookRow, Db};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const DB_NAME: &str = "library.db";

/// The revision of the rules that find a cover in a book file. A library that older rules read
/// has its books without a cover read again.
const COVER_RULES: &str = "2";

pub struct Library {
    pub root: PathBuf,
    pub db: Db,
}

impl Library {
    /// Opens the library in `root`, making the folder and its database when they are not there.
    pub fn open(root: &Path) -> Result<Library, String> {
        fs::create_dir_all(root).map_err(|e| format!("Could not make {}: {e}", root.display()))?;
        let db = Db::open(&root.join(DB_NAME)).map_err(|e| format!("Could not open {DB_NAME}: {e}"))?;
        Ok(Library { root: root.to_path_buf(), db })
    }

    /// Copies a book into the library and records it. The original is left where it was.
    pub fn add(&self, source: &Path, shelf: &str, now: i64) -> Result<BookId, String> {
        let format = book::format_of(source).ok_or("Ribbon opens EPUB, MOBI, AZW3 and FB2 files.")?;
        let parsed = book::open(source)?;
        let folder = self.root.join(shelf);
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

    /// The shelves: the folders inside the library folder, in the order they were made.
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

    /// Moves a book's file to a shelf, or to the library folder itself for `""`.
    pub fn shelve(&self, book: &BookRow, shelf: &str) -> Result<(), String> {
        let from = self.path_of(book);
        let folder = self.root.join(shelf);
        if from.parent() == Some(folder.as_path()) {
            return Ok(());
        }
        fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let stem = from.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let to = free_path(&folder, &stem, &book.format);
        fs::rename(&from, &to).map_err(|e| format!("Could not move {}: {e}", book.title))?;
        self.db.set_path(book.id, &self.relative(&to)).map_err(|e| e.to_string())
    }

    /// Puts a book's file in the system Trash and forgets the book, its highlights included.
    pub fn remove(&self, book: &BookRow) -> Result<(), String> {
        let file = self.path_of(book);
        if file.exists() {
            trash::delete(&file).map_err(|e| format!("Could not move {} to the Trash: {e}", book.title))?;
        }
        self.db.delete_book(book.id).map_err(|e| e.to_string())
    }

    /// Makes the database agree with the folder after changes made outside the app: a file
    /// moved between shelves keeps its row, and a book file dropped in is taken in where it lies.
    pub fn sync(&self, now: i64) -> Result<(), String> {
        let books = self.db.books().map_err(|e| e.to_string())?;
        let on_disk: BTreeSet<String> = self.files().iter().map(|f| self.relative(f)).collect();
        let known: BTreeSet<&str> = books.iter().map(|b| b.path.as_str()).collect();
        let mut strays: Vec<&String> = on_disk.iter().filter(|p| !known.contains(p.as_str())).collect();
        for book in books.iter().filter(|b| !on_disk.contains(&b.path)) {
            let name = book.path.rsplit('/').next().unwrap_or(&book.path);
            if let Some(at) = strays.iter().position(|p| p.rsplit('/').next() == Some(name)) {
                self.db.set_path(book.id, strays.remove(at)).map_err(|e| e.to_string())?;
            }
        }
        for path in strays {
            let file = path.split('/').fold(self.root.clone(), |p, part| p.join(part));
            let Some(format) = book::format_of(&file) else { continue };
            if let Ok(parsed) = book::open(&file) {
                self.record(&file, format, &parsed, now)?;
            }
        }
        self.find_covers(&books)?;
        self.count_words(&books)
    }

    /// Counts the words of the books that came in before Ribbon kept the count. A book
    /// whose file does not open keeps 0, and the count is not tried again.
    fn count_words(&self, books: &[BookRow]) -> Result<(), String> {
        if self.db.setting("words-counted").is_some() {
            return Ok(());
        }
        for book in books.iter().filter(|b| b.words == 0) {
            if let Ok(parsed) = book::open(&self.path_of(book)) {
                self.db.set_words(book.id, parsed.words()).map_err(|e| e.to_string())?;
            }
        }
        self.db.set_setting("words-counted", "1").map_err(|e| e.to_string())
    }

    /// Looks again in the files of the books that have no cover, once for each revision of the
    /// rules that find one.
    fn find_covers(&self, books: &[BookRow]) -> Result<(), String> {
        if self.db.setting("cover-rules").as_deref() == Some(COVER_RULES) {
            return Ok(());
        }
        for book in books.iter().filter(|b| !b.has_cover) {
            let cover = book::open(&self.path_of(book)).ok().and_then(|parsed| thumbnail(parsed.cover.as_deref()?));
            if let Some(cover) = cover {
                self.db.set_cover(book.id, &cover).map_err(|e| e.to_string())?;
            }
        }
        self.db.set_setting("cover-rules", COVER_RULES).map_err(|e| e.to_string())
    }

    /// Book files in the library folder and one level down.
    pub(crate) fn files(&self) -> Vec<PathBuf> {
        let list = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
        let top = list(&self.root);
        let nested = top.iter().filter(|p| p.is_dir()).flat_map(|d| list(d));
        top.iter().cloned().chain(nested).filter(|p| p.is_file() && book::format_of(p).is_some()).collect()
    }
}

/// "Moby-Dick, Herman Melville": how a book's file is named inside the library.
fn file_stem(meta: &Meta) -> String {
    let stem = if meta.author.is_empty() { meta.title.clone() } else { format!("{}, {}", meta.title, meta.author) };
    clean(&stem)
}

fn clean(name: &str) -> String {
    let cleaned: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '\0') || c.is_control() { ' ' } else { c }).collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned: String = cleaned.trim_matches('.').chars().take(120).collect();
    if cleaned.is_empty() { "Untitled".into() } else { cleaned }
}

/// A path in `folder` that no file has yet.
fn free_path(folder: &Path, stem: &str, ext: &str) -> PathBuf {
    (1..)
        .map(|n| folder.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} {n}.{ext}") }))
        .find(|p| !p.exists())
        .unwrap_or_else(|| folder.join(format!("{stem}.{ext}")))
}

const COVER_HEIGHT: u32 = 720;

/// A cover small enough to keep in the database, as JPEG.
pub fn thumbnail(bytes: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory(bytes).ok()?;
    let small = if image.height() > COVER_HEIGHT { image.resize(COVER_HEIGHT * 2, COVER_HEIGHT, image::imageops::FilterType::Lanczos3) } else { image };
    let mut out = io::Cursor::new(Vec::new());
    small.to_rgb8().write_to(&mut out, image::ImageFormat::Jpeg).ok()?;
    Some(out.into_inner())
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
    fn file_names_drop_what_a_folder_cannot_hold() {
        let meta = Meta { title: "Either/Or: A Fragment".into(), author: "S. Kierkegaard".into(), ..Meta::default() };
        assert_eq!(file_stem(&meta), "Either Or A Fragment, S. Kierkegaard");
    }
}
