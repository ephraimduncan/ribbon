use crate::book::Meta;
use crate::hash::FastMap;
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::BTreeMap;
use std::path::Path;

pub type BookId = i64;
type Result<T> = rusqlite::Result<T>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    None,
    Reading,
    Want,
    Finished,
}

impl Status {
    fn from_db(n: i64) -> Status {
        [Status::None, Status::Reading, Status::Want, Status::Finished].get(n as usize).copied().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    pub chapter: usize,
    pub block: usize,
    pub offset: usize,
}

#[derive(Clone, Debug, Default)]
pub struct BookRow {
    pub id: BookId,
    pub path: String,
    pub title: String,
    pub author: String,
    pub series: String,
    pub series_index: f64,
    pub tags: Vec<String>,
    pub rating: u8,
    pub format: String,
    pub description: String,
    pub published: String,
    pub translator: String,
    pub added: i64,
    pub opened: Option<i64>,
    pub status: Status,
    pub progress: f64,
    pub place: Place,
    pub reading: Reading,
    pub size: u64,
    pub words: Option<u64>,
    pub has_cover: bool,
    pub custom: BTreeMap<i64, String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    pub label: String,
    pub excerpt: String,
    pub page: u32,
    pub pages: u32,
    pub minutes_left: u32,
}

impl BookRow {
    pub fn shelf(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(shelf, _)| shelf)
    }

    pub fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Tint {
    #[default]
    Yellow,
    Green,
    Blue,
    Pink,
    Orange,
    Purple,
}

impl Tint {
    pub const ALL: [Tint; 6] = [Tint::Yellow, Tint::Green, Tint::Blue, Tint::Pink, Tint::Orange, Tint::Purple];

    pub fn name(self) -> &'static str {
        ["Yellow", "Green", "Blue", "Pink", "Orange", "Purple"][self as usize]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Stroke {
    #[default]
    Marker,
    Underline,
    Strike,
}

impl Stroke {
    pub const ALL: [Stroke; 3] = [Stroke::Marker, Stroke::Underline, Stroke::Strike];

    pub fn name(self) -> &'static str {
        ["Highlight", "Underline", "Strike through"][self as usize]
    }
}

pub type Pen = (Tint, Stroke);

fn pen_from_db(tint: i64, stroke: i64) -> Pen {
    (Tint::ALL.get(tint as usize).copied().unwrap_or_default(), Stroke::ALL.get(stroke as usize).copied().unwrap_or_default())
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Read {
    pub book: BookId,
    pub day: i32,
    pub seconds: i64,
    pub words: i64,
}

pub fn day_of(seconds: i64) -> i32 {
    use chrono::Datelike;
    chrono::DateTime::from_timestamp(seconds, 0).map_or(0, |time| time.with_timezone(&chrono::Local).date_naive().num_days_from_ce())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Highlight {
    pub id: i64,
    pub book: BookId,
    pub start: Place,
    pub end: Place,
    pub text: String,
    pub note: String,
    pub created: i64,
    pub label: String,
    pub page: u32,
    pub tint: Tint,
    pub stroke: Stroke,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bookmark {
    pub id: i64,
    pub book: BookId,
    pub place: Place,
    pub label: String,
    pub page: u32,
    pub created: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub id: i64,
    pub name: String,
    pub query: String,
}

pub struct Db {
    pub(super) conn: Connection,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS books (
    id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, title TEXT NOT NULL, author TEXT NOT NULL DEFAULT '',
    series TEXT NOT NULL DEFAULT '', series_index REAL NOT NULL DEFAULT 0, rating INTEGER NOT NULL DEFAULT 0,
    format TEXT NOT NULL, description TEXT NOT NULL DEFAULT '', published TEXT NOT NULL DEFAULT '',
    translator TEXT NOT NULL DEFAULT '', added INTEGER NOT NULL, opened INTEGER NOT NULL DEFAULT 0,
    status INTEGER NOT NULL DEFAULT 0, progress REAL NOT NULL DEFAULT 0,
    chapter INTEGER NOT NULL DEFAULT 0, block INTEGER NOT NULL DEFAULT 0, offset INTEGER NOT NULL DEFAULT 0,
    label TEXT NOT NULL DEFAULT '', excerpt TEXT NOT NULL DEFAULT '', page INTEGER NOT NULL DEFAULT 0,
    pages INTEGER NOT NULL DEFAULT 0, minutes_left INTEGER NOT NULL DEFAULT 0, size INTEGER NOT NULL DEFAULT 0,
    cover BLOB, words INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS tags (book INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE, tag TEXT NOT NULL, PRIMARY KEY (book, tag));
CREATE TABLE IF NOT EXISTS columns (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS cells (book INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    col INTEGER NOT NULL REFERENCES columns(id) ON DELETE CASCADE, value TEXT NOT NULL, PRIMARY KEY (book, col));
CREATE TABLE IF NOT EXISTS highlights (
    id INTEGER PRIMARY KEY, book INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE, chapter INTEGER NOT NULL,
    start_block INTEGER NOT NULL, start_offset INTEGER NOT NULL, end_block INTEGER NOT NULL, end_offset INTEGER NOT NULL,
    text TEXT NOT NULL, note TEXT NOT NULL DEFAULT '', created INTEGER NOT NULL, label TEXT NOT NULL DEFAULT '', page INTEGER NOT NULL DEFAULT 0,
    tint INTEGER NOT NULL DEFAULT 0, stroke INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS reading (book INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE, day INTEGER NOT NULL,
    seconds INTEGER NOT NULL, words INTEGER NOT NULL, PRIMARY KEY (book, day));
CREATE TABLE IF NOT EXISTS bookmarks (
    id INTEGER PRIMARY KEY, book INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE, chapter INTEGER NOT NULL,
    block INTEGER NOT NULL, offset INTEGER NOT NULL, label TEXT NOT NULL DEFAULT '', page INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS searches (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, query TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_highlights_book ON highlights(book, chapter, start_block, start_offset);
CREATE INDEX IF NOT EXISTS idx_bookmarks_book ON bookmarks(book, chapter, block, offset);
CREATE INDEX IF NOT EXISTS idx_reading_book ON reading(book);
";

/// All that a list of the books shows. The covers fill most of `books`, so the list comes from an index of these columns and never reads a cover.
/// If you change the columns, give the index a new name and drop the old one.
const LISTED: &str = "id, path, title, author, series, series_index, rating, format, description, published, translator, added, opened, status, progress, chapter, block, offset, label, excerpt, page, pages, minutes_left, size, cover IS NOT NULL, words";

impl Db {
    pub fn open(path: &Path) -> Result<Db> {
        Db::prepare(Connection::open(path)?)
    }

    pub fn open_read_only(path: &Path) -> Result<Connection> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        let _ = conn.execute_batch("PRAGMA query_only = ON; PRAGMA mmap_size = 67108864;");
        Ok(conn)
    }

    fn prepare(conn: Connection) -> Result<Db> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -16000;
             PRAGMA mmap_size = 67108864;",
        )?;
        conn.execute_batch(SCHEMA)?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 1 {
            for (table, column) in [("highlights", "tint"), ("highlights", "stroke"), ("books", "words")] {
                let known: i64 = conn.query_row(&format!("SELECT count(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
                if known == 0 {
                    conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0;"))?;
                }
            }
            conn.execute_batch("PRAGMA user_version = 1;")?;
        }
        // Without the space for this index, the library opens as before, and the next opening tries again.
        let _ = conn.execute_batch(&format!("CREATE INDEX IF NOT EXISTS idx_books_listed ON books({LISTED})"));
        Ok(Db { conn })
    }

    pub fn transaction<T>(&self, f: impl FnOnce(&Db) -> Result<T>) -> Result<T> {
        self.conn.prepare_cached("SAVEPOINT batch")?.execute([])?;
        let result = f(self).and_then(|out| {
            self.conn.prepare_cached("RELEASE SAVEPOINT batch")?.execute([])?;
            Ok(out)
        });
        if result.is_err() {
            let _ = self.conn.prepare_cached("ROLLBACK TO SAVEPOINT batch").and_then(|mut s| s.execute([]));
            let _ = self.conn.prepare_cached("RELEASE SAVEPOINT batch").and_then(|mut s| s.execute([]));
        }
        result
    }

    pub fn books(&self) -> Result<Vec<BookRow>> {
        let list = |from: &str| self.conn.prepare_cached(&format!("SELECT {LISTED} FROM {from} ORDER BY title COLLATE NOCASE"))?.query_map([], book_row)?.collect::<Result<Vec<_>>>();
        let mut books = list("books INDEXED BY idx_books_listed").or_else(|_| list("books"))?;
        let mut tags = self.conn.prepare_cached("SELECT book, tag FROM tags ORDER BY rowid")?;
        let mut cells = self.conn.prepare_cached("SELECT book, col, value FROM cells")?;
        let mut by_id: FastMap<BookId, usize> = FastMap::with_capacity_and_hasher(books.len(), Default::default());
        for (i, b) in books.iter().enumerate() {
            by_id.insert(b.id, i);
        }
        for row in tags.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
            let (book, tag) = row?;
            if let Some(&i) = by_id.get(&book) {
                books[i].tags.push(tag);
            }
        }
        for row in cells.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)))? {
            let (book, column, value) = row?;
            if let Some(&i) = by_id.get(&book) {
                books[i].custom.insert(column, value);
            }
        }
        Ok(books)
    }

    /// The books with only what tells their files apart. To read all of a large library takes too long for each look at its folder.
    pub fn book_files(&self) -> Result<Vec<BookRow>> {
        let mut stmt = self.conn.prepare_cached("SELECT id, path, size, format FROM books")?;
        stmt.query_map([], |r| Ok(BookRow { id: r.get(0)?, path: r.get(1)?, size: r.get::<_, i64>(2)? as u64, format: r.get(3)?, ..BookRow::default() }))?.collect()
    }

    /// The books with this size, with this title and author, or with one of these ids, and only what tells their files apart.
    /// In a row, the words come after the cover. To read them for all books takes too long.
    pub fn books_like(&self, size: u64, meta: &Meta, ids: &[BookId]) -> Result<Vec<BookRow>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, path, title, author, format, size, words FROM books WHERE size = ?1 OR title = ?2 AND author = ?3 OR id IN (SELECT value FROM json_each(?4)) ORDER BY title COLLATE NOCASE, id",
        )?;
        let row = |r: &Row| Ok(BookRow { id: r.get(0)?, path: r.get(1)?, title: r.get(2)?, author: r.get(3)?, format: r.get(4)?, size: r.get::<_, i64>(5)? as u64, words: Some(r.get::<_, i64>(6)? as u64), ..BookRow::default() });
        stmt.query_map(params![size as i64, meta.title, meta.author, format!("{ids:?}")], row)?.collect()
    }

    pub fn book_paths(&self) -> Result<Vec<(BookId, String)>> {
        // The plus keeps SQLite on the index of the paths. In the order of the table, it reads the covers.
        self.conn.prepare_cached("SELECT id, path FROM books ORDER BY +id")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    }

    pub fn books_without_cover(&self) -> Result<Vec<(BookId, String)>> {
        self.conn.prepare_cached("SELECT id, path FROM books WHERE cover IS NULL ORDER BY id")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    }

    pub fn books_without_words(&self) -> Result<Vec<(BookId, String)>> {
        self.conn.prepare_cached("SELECT id, path FROM books WHERE words = 0 ORDER BY id")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    }

    pub fn add_book(&self, path: &str, format: &str, meta: &Meta, (size, words): (u64, usize), cover: Option<&[u8]>, now: i64) -> Result<BookId> {
        let mut stmt = self.conn.prepare_cached(
            "INSERT INTO books (path, title, author, series, series_index, format, description, published, translator, added, size, cover, words) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        stmt.execute(params![path, meta.title, meta.author, meta.series, meta.series_index, format, meta.description, meta.published, meta.translator, now, size as i64, cover, words as i64])?;
        let id = self.conn.last_insert_rowid();
        self.set_tags(id, &meta.tags)?;
        Ok(id)
    }

    pub fn set_meta(&self, id: BookId, meta: &Meta) -> Result<()> {
        self.conn
            .prepare_cached("UPDATE books SET title = ?2, author = ?3, series = ?4, series_index = ?5, description = ?6, published = ?7, translator = ?8 WHERE id = ?1")?
            .execute(params![id, meta.title, meta.author, meta.series, meta.series_index, meta.description, meta.published, meta.translator])?;
        self.set_tags(id, &meta.tags)
    }

    pub fn set_tags(&self, id: BookId, tags: &[String]) -> Result<()> {
        self.conn.prepare_cached("DELETE FROM tags WHERE book = ?1")?.execute([id])?;
        let mut insert = self.conn.prepare_cached("INSERT OR IGNORE INTO tags (book, tag) VALUES (?1, ?2)")?;
        for tag in tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
            insert.execute(params![id, tag])?;
        }
        Ok(())
    }

    pub fn set_rating(&self, id: BookId, rating: u8) -> Result<()> {
        self.conn.prepare_cached("UPDATE books SET rating = ?2 WHERE id = ?1")?.execute(params![id, rating.min(5)]).map(drop)
    }

    pub fn set_status(&self, id: BookId, status: Status) -> Result<()> {
        self.conn.prepare_cached("UPDATE books SET status = ?2 WHERE id = ?1")?.execute(params![id, status as i64]).map(drop)
    }

    pub fn set_path(&self, id: BookId, path: &str) -> Result<()> {
        self.conn.prepare_cached("UPDATE books SET path = ?2 WHERE id = ?1")?.execute(params![id, path]).map(drop)
    }

    /// Gives a book its file. A cover that the book has stays, because the user can have chosen it.
    pub fn set_file(&self, id: BookId, path: &str, (size, words): (u64, usize), cover: Option<&[u8]>) -> Result<()> {
        self.conn
            .prepare_cached("UPDATE books SET path = ?2, size = ?3, words = ?4, cover = COALESCE(cover, ?5) WHERE id = ?1")?
            .execute(params![id, path, size as i64, words as i64, cover])
            .map(drop)
    }

    pub fn set_words(&self, id: BookId, words: usize) -> Result<()> {
        self.conn.prepare_cached("UPDATE books SET words = ?2 WHERE id = ?1")?.execute(params![id, words as i64]).map(drop)
    }

    pub fn set_cover(&self, id: BookId, cover: &[u8]) -> Result<()> {
        self.conn.prepare_cached("UPDATE books SET cover = ?2 WHERE id = ?1")?.execute(params![id, cover]).map(drop)
    }

    pub fn cover(&self, id: BookId) -> Result<Option<Vec<u8>>> {
        Ok(self.conn.prepare_cached("SELECT cover FROM books WHERE id = ?1")?.query_row([id], |r| r.get(0)).optional()?.flatten())
    }

    pub fn delete_book(&self, id: BookId) -> Result<()> {
        self.conn.prepare_cached("DELETE FROM books WHERE id = ?1")?.execute([id]).map(drop)
    }

    pub fn save_place(&self, id: BookId, place: Place, progress: f64, reading: &Reading, now: i64) -> Result<()> {
        let status = if progress >= 0.999 { Status::Finished } else { Status::Reading };
        self.conn
            .prepare_cached("UPDATE books SET chapter = ?2, block = ?3, offset = ?4, progress = ?5, label = ?6, excerpt = ?7, page = ?8, pages = ?9, minutes_left = ?10, opened = ?11, status = ?12 WHERE id = ?1")?
            .execute(params![id, place.chapter as i64, place.block as i64, place.offset as i64, progress, reading.label, reading.excerpt, reading.page, reading.pages, reading.minutes_left, now, status as i64])
            .map(drop)
    }

    pub fn highlights(&self, book: Option<BookId>) -> Result<Vec<Highlight>> {
        let map_row = |r: &Row| {
            let chapter = r.get::<_, i64>(2)? as usize;
            let place = |block: usize, offset: usize| Ok::<_, rusqlite::Error>(Place { chapter, block: r.get::<_, i64>(block)? as usize, offset: r.get::<_, i64>(offset)? as usize });
            let (tint, stroke) = pen_from_db(r.get(12)?, r.get(13)?);
            Ok(Highlight { id: r.get(0)?, book: r.get(1)?, start: place(3, 4)?, end: place(5, 6)?, text: r.get(7)?, note: r.get(8)?, created: r.get(9)?, label: r.get(10)?, page: r.get(11)?, tint, stroke })
        };
        match book {
            Some(id) => self
                .conn
                .prepare_cached("SELECT id, book, chapter, start_block, start_offset, end_block, end_offset, text, note, created, label, page, tint, stroke FROM highlights WHERE book = ?1 ORDER BY chapter, start_block, start_offset")?
                .query_map([id], map_row)?
                .collect(),
            None => {
                let mut all = self
                    .conn
                    .prepare_cached("SELECT id, book, chapter, start_block, start_offset, end_block, end_offset, text, note, created, label, page, tint, stroke FROM highlights")?
                    .query_map([], map_row)?
                    .collect::<Result<Vec<_>>>()?;
                // For this order SQLite walks an index and looks up each row in the table.
                all.sort_unstable_by_key(|h| (h.book, h.start, h.id));
                Ok(all)
            }
        }
    }

    pub fn add_highlight(&self, h: &Highlight) -> Result<i64> {
        self.conn
            .prepare_cached("INSERT INTO highlights (book, chapter, start_block, start_offset, end_block, end_offset, text, note, created, label, page, tint, stroke) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)")?
            .execute(params![h.book, h.start.chapter as i64, h.start.block as i64, h.start.offset as i64, h.end.block as i64, h.end.offset as i64, h.text, h.note, h.created, h.label, h.page, h.tint as i64, h.stroke as i64])?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn set_note(&self, id: i64, note: &str) -> Result<()> {
        self.conn.prepare_cached("UPDATE highlights SET note = ?2 WHERE id = ?1")?.execute(params![id, note]).map(drop)
    }

    pub fn set_pen(&self, id: i64, (tint, stroke): Pen) -> Result<()> {
        self.conn.prepare_cached("UPDATE highlights SET tint = ?2, stroke = ?3 WHERE id = ?1")?.execute(params![id, tint as i64, stroke as i64]).map(drop)
    }

    pub fn add_reading(&self, read: Read) -> Result<()> {
        self.conn
            .prepare_cached("INSERT INTO reading (book, day, seconds, words) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(book, day) DO UPDATE SET seconds = seconds + ?3, words = words + ?4")?
            .execute(params![read.book, read.day, read.seconds, read.words])
            .map(drop)
    }

    pub fn reading(&self) -> Result<Vec<Read>> {
        self.conn.prepare_cached("SELECT book, day, seconds, words FROM reading ORDER BY day")?.query_map([], |r| Ok(Read { book: r.get(0)?, day: r.get(1)?, seconds: r.get(2)?, words: r.get(3)? }))?.collect()
    }

    pub fn delete_highlight(&self, id: i64) -> Result<()> {
        self.conn.prepare_cached("DELETE FROM highlights WHERE id = ?1")?.execute([id]).map(drop)
    }

    pub fn bookmarks(&self, book: BookId) -> Result<Vec<Bookmark>> {
        self.conn
            .prepare_cached("SELECT id, book, chapter, block, offset, label, page, created FROM bookmarks WHERE book = ?1 ORDER BY chapter, block, offset")?
            .query_map([book], |r| {
                let place = Place { chapter: r.get::<_, i64>(2)? as usize, block: r.get::<_, i64>(3)? as usize, offset: r.get::<_, i64>(4)? as usize };
                Ok(Bookmark { id: r.get(0)?, book: r.get(1)?, place, label: r.get(5)?, page: r.get(6)?, created: r.get(7)? })
            })?
            .collect()
    }

    pub fn add_bookmark(&self, b: &Bookmark) -> Result<i64> {
        self.conn
            .prepare_cached("INSERT INTO bookmarks (book, chapter, block, offset, label, page, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")?
            .execute(params![b.book, b.place.chapter as i64, b.place.block as i64, b.place.offset as i64, b.label, b.page, b.created])?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn delete_bookmark(&self, id: i64) -> Result<()> {
        self.conn.prepare_cached("DELETE FROM bookmarks WHERE id = ?1")?.execute([id]).map(drop)
    }

    pub fn searches(&self) -> Result<Vec<Named>> {
        self.named("SELECT id, name, query FROM searches ORDER BY id")
    }

    pub fn save_search(&self, name: &str, query: &str) -> Result<()> {
        self.conn.prepare_cached("INSERT INTO searches (name, query) VALUES (?1, ?2) ON CONFLICT(name) DO UPDATE SET query = ?2")?.execute(params![name, query]).map(drop)
    }

    pub fn delete_search(&self, id: i64) -> Result<()> {
        self.conn.prepare_cached("DELETE FROM searches WHERE id = ?1")?.execute([id]).map(drop)
    }

    pub fn columns(&self) -> Result<Vec<Named>> {
        self.named("SELECT id, name, '' FROM columns ORDER BY id")
    }

    pub fn add_column(&self, name: &str) -> Result<i64> {
        self.conn.prepare_cached("INSERT OR IGNORE INTO columns (name) VALUES (?1)")?.execute([name])?;
        self.conn.prepare_cached("SELECT id FROM columns WHERE name = ?1")?.query_row([name], |r| r.get(0))
    }

    pub fn delete_column(&self, id: i64) -> Result<()> {
        self.conn.prepare_cached("DELETE FROM columns WHERE id = ?1")?.execute([id]).map(drop)
    }

    pub fn set_cell(&self, book: BookId, column: i64, value: &str) -> Result<()> {
        let value = value.trim();
        if value.is_empty() {
            return self.conn.prepare_cached("DELETE FROM cells WHERE book = ?1 AND col = ?2")?.execute(params![book, column]).map(drop);
        }
        self.conn.prepare_cached("INSERT INTO cells (book, col, value) VALUES (?1, ?2, ?3) ON CONFLICT(book, col) DO UPDATE SET value = ?3")?.execute(params![book, column, value]).map(drop)
    }

    fn named(&self, sql: &str) -> Result<Vec<Named>> {
        self.conn.prepare_cached(sql)?.query_map([], |r| Ok(Named { id: r.get(0)?, name: r.get(1)?, query: r.get(2)? }))?.collect()
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        self.conn.prepare_cached("SELECT value FROM settings WHERE key = ?1").ok()?.query_row([key], |r| r.get(0)).ok()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.prepare_cached("INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2")?.execute(params![key, value]).map(drop)
    }
}

fn book_row(r: &Row) -> Result<BookRow> {
    Ok(BookRow {
        id: r.get(0)?,
        path: r.get(1)?,
        title: r.get(2)?,
        author: r.get(3)?,
        series: r.get(4)?,
        series_index: r.get(5)?,
        rating: r.get(6)?,
        format: r.get(7)?,
        description: r.get(8)?,
        published: r.get(9)?,
        translator: r.get(10)?,
        added: r.get(11)?,
        opened: Some(r.get(12)?).filter(|&opened| opened > 0),
        status: Status::from_db(r.get(13)?),
        progress: r.get(14)?,
        place: Place { chapter: r.get::<_, i64>(15)? as usize, block: r.get::<_, i64>(16)? as usize, offset: r.get::<_, i64>(17)? as usize },
        reading: Reading { label: r.get(18)?, excerpt: r.get(19)?, page: r.get(20)?, pages: r.get(21)?, minutes_left: r.get(22)? },
        size: r.get::<_, i64>(23)? as u64,
        has_cover: r.get(24)?,
        words: Some(r.get::<_, i64>(25)? as u64).filter(|&words| words > 0),
        tags: Vec::new(),
        custom: BTreeMap::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_that_cannot_commit_leaves_no_open_transaction() {
        let db = Db::prepare(Connection::open_in_memory().unwrap()).unwrap();
        // A deferred key fails at the release, as a full disk does, and not in the batch.
        let failed = db.transaction(|db| {
            db.conn.execute_batch("PRAGMA defer_foreign_keys = ON;")?;
            db.conn.execute("INSERT INTO tags (book, tag) VALUES (99, 'sea')", [])
        });
        assert!(failed.is_err());
        assert!(db.conn.is_autocommit());
        db.transaction(|db| db.set_setting("layout", "table")).unwrap();
        assert_eq!(db.setting("layout").as_deref(), Some("table"));
    }

    fn stocked() -> Db {
        let db = Db::prepare(Connection::open_in_memory().unwrap()).unwrap();
        for (path, title, cover) in [("a.fb2", "Lord Jim", Some(b"a cover".as_slice())), ("b.fb2", "heart of darkness", None), ("c.fb2", "lord jim", None)] {
            db.add_book(path, "fb2", &Meta { title: title.into(), tags: vec!["sea".into()], ..Meta::default() }, (100, 7), cover, 10).unwrap();
        }
        db
    }

    #[test]
    fn a_full_disk_costs_the_index_and_not_the_list() {
        let list = |db: &Db| format!("{:?}", db.books().unwrap());
        let indexed = |db: &Db| db.conn.prepare("SELECT 1 FROM sqlite_schema WHERE name = 'idx_books_listed'").unwrap().exists([]).unwrap();
        let db = stocked();
        assert_eq!(db.books().unwrap().iter().map(|b| (b.id, b.has_cover)).collect::<Vec<_>>(), [(2, false), (1, true), (3, false)]);
        let before = list(&db);

        db.conn.execute_batch("DROP INDEX idx_books_listed; VACUUM; PRAGMA max_page_count = 1;").unwrap();
        let db = Db::prepare(db.conn).unwrap();
        assert!(!indexed(&db));
        assert_eq!(list(&db), before);

        db.conn.execute_batch("PRAGMA max_page_count = 1000;").unwrap();
        let db = Db::prepare(db.conn).unwrap();
        assert!(indexed(&db));
        assert_eq!(list(&db), before);
    }

    #[test]
    fn highlights_come_in_the_order_of_their_books_and_places() {
        let db = stocked();
        let at = |chapter, block, offset| Place { chapter, block, offset };
        for (book, start) in [(2, at(0, 0, 0)), (1, at(1, 0, 0)), (1, at(0, 2, 0)), (1, at(0, 1, 9)), (1, at(0, 2, 0))] {
            db.add_highlight(&Highlight { book, start, ..Highlight::default() }).unwrap();
        }
        assert_eq!(db.highlights(None).unwrap().iter().map(|h| h.id).collect::<Vec<_>>(), [4, 3, 5, 2, 1]);
    }
}
