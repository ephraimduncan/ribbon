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
const SHELF_ORDER: &str = "shelves";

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
        let books = self.db.books().map_err(|e| e.to_string())?;
        let size = fs::metadata(source).map_or(0, |m| m.len());
        let own = self.own_file(source);
        let lost = self.lost_book(&books, &parsed, format, size, shelf);
        let known = match own.as_ref().and_then(|file| file.canonicalize().ok()) {
            Some(file) => books.iter().any(|b| self.path_of(b).canonicalize().is_ok_and(|path| path == file)),
            // A library can have two copies of a book, and the one that lost its file gets it back.
            None => lost.is_none_or(|b| b.size != size) && books.iter().any(|b| b.size == size && same_bytes(source, &self.path_of(b))),
        };
        if known {
            return Err("This book is already in the library.".into());
        }
        let id = lost.map(|b| b.id);
        if let Some(file) = own {
            return self.record(&file, format, &parsed, id, now);
        }
        let shelf = lost.filter(|_| shelf.is_empty()).map_or(shelf, |b| b.shelf());
        let folder = self.folder(shelf).map_err(|e| e.to_string())?;
        let target = self.free_path(&folder, &file_stem(&parsed.meta), format, id)?;
        let copied = fs::copy(source, &target).map_err(|e| format!("Could not copy the book: {e}"));
        copied.and_then(|_| self.record(&target, format, &parsed, id, now)).inspect_err(|_| drop(fs::remove_file(&target)))
    }

    /// The book that lost this file, or a different edition of it. A file name with no author is too general to find an edition.
    fn lost_book<'a>(&self, books: &'a [BookRow], parsed: &book::Book, format: &str, size: u64, shelf: &str) -> Option<&'a BookRow> {
        let name = backup::fold(&format!("{}.{format}", file_stem(&parsed.meta)));
        let words = parsed.words() as u64;
        books
            .iter()
            .filter(|b| b.format == format)
            .filter(|b| b.size == size && (b.title == parsed.meta.title || b.words == Some(words)) || !parsed.meta.author.is_empty() && backup::fold(b.file_name()) == name)
            .filter(|b| !self.path_of(b).exists())
            .max_by_key(|b| (b.size == size, b.shelf() == shelf))
    }

    /// The path in the library of a file that is there already, where `sync` looks for books.
    fn own_file(&self, source: &Path) -> Option<PathBuf> {
        let source = source.canonicalize().ok()?;
        let file = self.root.join(source.strip_prefix(self.root.canonicalize().ok()?).ok()?);
        self.files().contains(&file).then_some(file)
    }

    /// A book that lost its file gets this one and keeps its row, with the highlights and the place.
    fn record(&self, file: &Path, format: &str, parsed: &book::Book, lost: Option<BookId>, now: i64) -> Result<BookId, String> {
        let path = self.relative(file);
        let about = (fs::metadata(file).map(|m| m.len()).unwrap_or(0), parsed.words());
        let cover = parsed.cover.as_deref().and_then(thumbnail);
        self.db
            .transaction(|db| match lost {
                Some(id) => db.set_file(id, &path, about, cover.as_deref()).map(|()| id),
                None => db.add_book(&path, format, &parsed.meta, about, cover.as_deref(), now),
            })
            .map_err(|e| e.to_string())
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

    pub fn add_shelf(&self, name: &str) -> io::Result<()> {
        self.folder(name).map(drop)
    }

    /// The folder of a shelf, by the name that it has on the disk: a new shelf gets a clean name, but the file manager can make other names.
    fn folder(&self, shelf: &str) -> io::Result<PathBuf> {
        if shelf.is_empty() {
            return Ok(self.root.clone());
        }
        let known = self.shelves().iter().any(|name| backup::fold(name) == backup::fold(shelf));
        let folder = self.root.join(if known { shelf.to_string() } else { clean(shelf) });
        fs::create_dir_all(&folder)?;
        // macOS finds a folder also by a name with another letter case or Unicode form.
        let real = folder.canonicalize()?;
        let inside = real.parent() == Some(self.root.canonicalize()?.as_path());
        Ok(real.file_name().filter(|_| inside).map_or(folder, |name| self.root.join(name)))
    }

    pub fn shelve(&self, book: &BookRow, shelf: &str) -> Result<(), String> {
        let from = self.path_of(book);
        let folder = self.folder(shelf).map_err(|e| e.to_string())?;
        if from.parent() == Some(folder.as_path()) {
            return Ok(());
        }
        let stem = from.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let to = self.free_path(&folder, &stem, &book.format, Some(book.id))?;
        fs::rename(&from, &to).map_err(|e| format!("Could not move {}: {e}", book.title))?;
        self.db.set_path(book.id, &self.relative(&to)).map_err(|e| e.to_string()).inspect_err(|_| drop(fs::rename(&to, &from)))
    }

    /// A path with no file, that no other book has: a book whose file went away keeps its path.
    fn free_path(&self, folder: &Path, stem: &str, ext: &str, of: Option<BookId>) -> Result<PathBuf, String> {
        let books = self.db.book_paths().map_err(|e| e.to_string())?;
        let taken: FastSet<String> = books.iter().filter(|(id, _)| Some(*id) != of).map(|(_, path)| backup::fold(path)).collect();
        Ok((1..)
            .map(|n| folder.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} {n}.{ext}") }))
            .find(|p| !p.exists() && !taken.contains(&backup::fold(&self.relative(p))))
            .unwrap_or_else(|| folder.join(format!("{stem}.{ext}"))))
    }

    pub fn remove(&self, book: &BookRow) -> Result<(), String> {
        let file = self.path_of(book);
        if file.exists() {
            trash::delete(&file).map_err(|e| format!("Could not move {} to the Trash: {e}", book.title))?;
        }
        self.db.delete_book(book.id).map_err(|e| e.to_string())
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
        lib.shelve(&book(ids[1]), "Moor").unwrap();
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
            lib.shelve(&lib.db.books().unwrap()[0], shelf).unwrap();
            lib.db.books().unwrap()[0].path.clone()
        };
        assert_eq!(lib.db.books().unwrap()[0].shelf(), "Two  spaces");
        assert_eq!(shelf_of("Martin Luther King Jr."), "Martin Luther King Jr./Heart of Darkness, Joseph Conrad.fb2");
        if lib.root.join("fiction").exists() {
            assert_eq!(shelf_of("two  spaces"), "Two  spaces/Heart of Darkness, Joseph Conrad.fb2");
            assert_eq!(shelf_of("fiction"), "Fiction/Heart of Darkness, Joseph Conrad.fb2");
            assert_eq!(shelf_of("Fiction"), "Fiction/Heart of Darkness, Joseph Conrad.fb2");
            assert_eq!(shelf_of("caf\u{e9}"), "Cafe\u{301}/Heart of Darkness, Joseph Conrad.fb2");
        }
        assert_eq!(lib.shelves().len(), 4);
    }

    #[test]
    fn a_shelf_is_a_folder() {
        let (_dir, lib, source) = library("shelf");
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
        let (_dir, lib, source) = library("sync");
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
        let meta = Meta { title: "What Is \"Art\"?".into(), author: "<Leo> Tolstoy|*".into(), ..Meta::default() };
        assert_eq!(file_stem(&meta), "What Is Art, Leo Tolstoy");
        assert_eq!(clean(&"\u{6587}".repeat(130)), "\u{6587}".repeat(80));
        assert_eq!(clean("... ..."), "Untitled");
        assert_eq!(clean(". .hidden"), "hidden");
        assert_eq!(clean("../escaped"), "escaped");
    }

    #[test]
    fn shelve_stays_inside_the_library_and_sync_counts_moved_books() {
        let (_dir, lib, source) = library("inv");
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
