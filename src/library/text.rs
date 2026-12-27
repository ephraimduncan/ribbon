use super::db::{BookId, Place};
use super::{par_map, search};
use crate::bible::books::Passage;
use crate::bible::reference;
use crate::book::{self, Block, Book, Kind};
use crate::hash::{FastMap, FastSet};
use rusqlite::{Connection, OptionalExtension, params};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};

/// Raise this when the index keeps other text or other tokens. Each library then builds its index again.
const VERSION: i64 = 3;

/// The version is in the name, so that a new version starts with a new file. SQLite can need seconds to empty a large index.
pub fn file_name(library: u64) -> String {
    format!("{library:016x}-{VERSION}.db")
}

/// The rowid of a block holds the id of its book in the high bits, so that the blocks of one book are one range of rowids.
const BOOK_BITS: u32 = 24;

/// A citation has a row in `verses` for each unbroken run of its verses. `quote` is the block with its quotation, when that is not its own block.
const SCHEMA: &str = "
CREATE TABLE books (id INTEGER PRIMARY KEY, size INTEGER NOT NULL);
CREATE TABLE heads (book INTEGER NOT NULL, chapter INTEGER NOT NULL, block INTEGER NOT NULL, title TEXT NOT NULL);
CREATE INDEX heads_at ON heads(book, chapter, block);
CREATE VIRTUAL TABLE blocks USING fts5(text, chapter UNINDEXED, block UNINDEXED, through UNINDEXED, tokenize = 'porter unicode61 remove_diacritics 2');
CREATE TABLE verses (row INTEGER NOT NULL, start INTEGER NOT NULL, end INTEGER NOT NULL, quote INTEGER, bible INTEGER NOT NULL, chapter INTEGER NOT NULL, first INTEGER NOT NULL, last INTEGER NOT NULL);
CREATE INDEX verses_of ON verses(bible, chapter);
CREATE INDEX verses_row ON verses(row);
";

/// A quotation of more verses than this counts for its first verses only, so that "Psalm 119:1-176" does not fill the list.
const MOST_VERSES: usize = 40;

/// Books parsed at the same time while the index is built.
const AT_ONCE: usize = 4;

#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub id: BookId,
    pub path: String,
    pub size: u64,
}

impl Listed {
    fn file(&self, root: &Path) -> PathBuf {
        self.path.split('/').fold(root.to_path_buf(), |path, part| path.join(part))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    /// Books that the last run could not put in the index.
    pub failed: usize,
    /// The runs that came to an end, so that a short run is news too.
    pub runs: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub book: BookId,
    pub place: Place,
    pub head: String,
    pub through: f32,
    pub text: String,
    pub marks: Vec<Range<usize>>,
    /// The found words as bytes of the whole block, where `marks` are bytes of `text`.
    pub found: Vec<Range<usize>>,
    /// Where the book opens: at `place`, or at the quotation that stands before it.
    pub opens: Place,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BookHits {
    pub book: BookId,
    pub count: usize,
    pub hits: Vec<Hit>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cite {
    pub passage: Passage,
    pub hit: Hit,
}

pub struct TextIndex {
    conn: Connection,
}

impl TextIndex {
    pub fn open(file: &Path) -> rusqlite::Result<TextIndex> {
        if let Some(folder) = file.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let conn = Connection::open(file)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA temp_store = MEMORY; BEGIN IMMEDIATE;")?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != VERSION {
            conn.execute_batch(&format!(
                "DROP TABLE IF EXISTS books; DROP TABLE IF EXISTS heads; DROP TABLE IF EXISTS blocks; DROP TABLE IF EXISTS verses; {SCHEMA} PRAGMA user_version = {VERSION};"
            ))?;
        }
        conn.execute_batch("COMMIT")?;
        Ok(TextIndex { conn })
    }

    pub fn sizes(&self) -> rusqlite::Result<FastMap<BookId, u64>> {
        self.conn.prepare_cached("SELECT id, size FROM books")?.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))?.collect()
    }

    pub fn add(&self, listed: &Listed, book: &Book) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        self.forget(listed.id)?;
        let mut put = self.conn.prepare_cached("INSERT INTO blocks (rowid, text, chapter, block, through) VALUES (?1, ?2, ?3, ?4, ?5)")?;
        let mut cite = self.conn.prepare_cached("INSERT INTO verses (row, start, end, quote, bible, chapter, first, last) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")?;
        let total = book.words().max(1);
        let mut words = 0;
        let mut row = listed.id << BOOK_BITS;
        for (chapter, c) in book.chapters.iter().enumerate() {
            let mut above = None;
            for (block, b) in c.blocks.iter().enumerate() {
                let through = words * 1000 / total;
                words += b.words();
                if matches!(b.kind, Kind::Image | Kind::Break) || b.text.trim().is_empty() || is_contents_entry(b, (chapter, block)) {
                    continue;
                }
                put.execute(params![row, b.text, chapter as i64, block as i64, through as i64])?;
                let heading = matches!(b.kind, Kind::Heading(_));
                let mut quotation = !heading;
                let cited: Vec<_> = reference::all(&b.text).filter(|(at, passage)| cites_verses(&b.text[at.start..], passage)).collect();
                // The passages of one reference start at the same byte, and the last one ends where the reference ends.
                for passages in cited.chunk_by(|a, b| a.0.start == b.0.start) {
                    let alone = passages.last().is_some_and(|(at, _)| quotes_alone(&b.text, at.clone()));
                    quotation &= !alone;
                    let quote = above.filter(|_| !heading && alone);
                    for (at, passage) in passages {
                        for (first, last) in passage.runs() {
                            cite.execute(params![row, at.start as i64, at.end as i64, quote, passage.book as i64, passage.chapter, first, last])?;
                        }
                    }
                }
                above = quotation.then_some(row);
                row += 1;
            }
        }
        let mut head = self.conn.prepare_cached("INSERT INTO heads (book, chapter, block, title) VALUES (?1, ?2, ?3, ?4)")?;
        for (entry, named) in book.toc.iter().zip(crate::reader::numbered_toc(&book.toc)) {
            let block = heading_above(book, entry.chapter, entry.block);
            head.execute(params![listed.id, entry.chapter as i64, block as i64, crate::reader::label(&named)])?;
        }
        self.conn.prepare_cached("INSERT INTO books (id, size) VALUES (?1, ?2)")?.execute(params![listed.id, listed.size as i64])?;
        tx.commit()
    }

    pub fn forget(&self, id: BookId) -> rusqlite::Result<()> {
        let rows = rows_of(id);
        self.conn.prepare_cached("DELETE FROM blocks WHERE rowid >= ?1 AND rowid < ?2")?.execute([rows.start, rows.end])?;
        self.conn.prepare_cached("DELETE FROM verses WHERE row >= ?1 AND row < ?2")?.execute([rows.start, rows.end])?;
        self.conn.prepare_cached("DELETE FROM heads WHERE book = ?1")?.execute([id])?;
        self.conn.prepare_cached("DELETE FROM books WHERE id = ?1")?.execute([id]).map(drop)
    }

    /// The books that answer the words, with the most answers first, and the best `per_book` answers in each.
    pub fn search(&self, words: &str, per_book: usize) -> rusqlite::Result<Vec<BookHits>> {
        let Some(asked) = expression(words) else { return Ok(Vec::new()) };
        // The indexer can remove a book between two reads, so all of them read one state of the index.
        let _read = self.conn.unchecked_transaction()?;
        // One pass finds the best rows, and a second pass reads their text. CROSS JOIN keeps SQLite from a look-up of each best row, which would read the whole list of a prefix each time.
        let mut find = self.conn.prepare_cached(&format!(
            "WITH best AS MATERIALIZED (
                SELECT id, n, count, top FROM (
                    SELECT id, row_number() OVER books AS n, count(*) OVER books AS count, min(score) OVER books AS top FROM (
                        SELECT rowid AS id, bm25(blocks) AS score FROM blocks WHERE blocks MATCH ?1
                    ) WINDOW books AS (PARTITION BY id >> {BOOK_BITS} ORDER BY score ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING)
                ) WHERE n <= ?2
            )
            SELECT id, count, chapter, block, through, highlight(blocks, 0, char(1), char(2)) FROM blocks CROSS JOIN best ON id = blocks.rowid
            WHERE blocks MATCH ?1 ORDER BY count DESC, top, id >> {BOOK_BITS}, n"
        ))?;
        let mut rows = find.query(params![asked, per_book as i64])?;
        let mut found: Vec<BookHits> = Vec::new();
        while let Some(r) = rows.next()? {
            let (row, chapter, block) = (r.get(0)?, r.get(2)?, r.get(3)?);
            let hit = marked_hit(row, chapter, block, r.get(4)?, &r.get::<_, String>(5)?, self.head(row >> BOOK_BITS, chapter, block)?);
            match found.last_mut() {
                Some(last) if last.book == hit.book => last.hits.push(hit),
                _ => found.push(BookHits { book: hit.book, count: r.get::<_, i64>(1)? as usize, hits: vec![hit] }),
            }
        }
        Ok(found)
    }

    /// Each answer in one book, in the order of the book.
    pub fn hits_in(&self, book: BookId, words: &str) -> rusqlite::Result<Vec<Hit>> {
        let Some(asked) = expression(words) else { return Ok(Vec::new()) };
        let rows = rows_of(book);
        let mut find = self.conn.prepare_cached("SELECT rowid, chapter, block, through, highlight(blocks, 0, char(1), char(2)) FROM blocks WHERE blocks MATCH ?1 AND rowid >= ?2 AND rowid < ?3 ORDER BY rowid")?;
        let found: Vec<(i64, i64, i64, i64, String)> = find.query_map(params![asked, rows.start, rows.end], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<rusqlite::Result<_>>()?;
        let heads: Vec<(i64, i64, String)> = self
            .conn
            .prepare_cached("SELECT chapter, block, title FROM heads WHERE book = ?1 ORDER BY chapter, block, rowid")?
            .query_map([book], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let head = |chapter, block| heads[..heads.partition_point(|h| (h.0, h.1) <= (chapter, block))].last().map_or(String::new(), |h| h.2.clone());
        Ok(found.into_iter().map(|(row, chapter, block, through, marked)| marked_hit(row, chapter, block, through, &marked, head(chapter, block))).collect())
    }

    /// The places in the books that cite the passage, or any verse of its chapter when the passage has no verse.
    pub fn citing(&self, passage: &Passage) -> rusqlite::Result<Vec<Cite>> {
        let _read = self.conn.unchecked_transaction()?;
        let mut find = self.conn.prepare_cached(
            "SELECT v.row, v.start, v.end, v.quote, v.first, v.last, b.chapter, b.block, b.through, b.text FROM verses v JOIN blocks b ON b.rowid = v.row
             WHERE v.bible = ?1 AND v.chapter = ?2 ORDER BY v.row, v.start, v.rowid",
        )?;
        type Row = (i64, usize, usize, Option<i64>, u16, u16, i64, i64, i64, String);
        let rows: Vec<Row> = find
            .query_map(params![passage.book as i64, passage.chapter], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as usize, r.get::<_, i64>(2)? as usize, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut cites = Vec::new();
        for runs in rows.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
            let verses: Vec<u16> = runs.iter().flat_map(|run| run.4..=run.5).collect();
            if !passage.verses.is_empty() && !passage.verses.iter().any(|verse| verses.contains(verse)) {
                continue;
            }
            let &(row, start, _, quote, _, _, chapter, block, through, ref text) = &runs[0];
            let end = runs[runs.len() - 1].2;
            let book = row >> BOOK_BITS;
            let place = Place { chapter: chapter as usize, block: block as usize, offset: start };
            let found: Vec<Range<usize>> = std::iter::once(start..end).collect();
            let (opens, (text, marks)) = match quote {
                Some(quote) => {
                    let (block, text) = self.quotation(quote)?;
                    (Place { block, offset: 0, ..place }, clip(&text, &[]))
                }
                None => (place, clip(text, &found)),
            };
            let hit = Hit { book, place, head: self.head(book, chapter, block)?, through: through as f32 / 1000.0, text, marks, found, opens };
            cites.push(Cite { passage: Passage { book: passage.book, chapter: passage.chapter, verses }, hit });
        }
        Ok(cites)
    }

    /// Each verse of a chapter that the books quote, with the number of books that quote it.
    pub fn quoted(&self, bible: usize, chapter: u16) -> rusqlite::Result<Vec<(u16, usize)>> {
        let mut books: std::collections::BTreeMap<u16, FastSet<BookId>> = std::collections::BTreeMap::new();
        let mut find = self.conn.prepare_cached("SELECT row, start, first, last FROM verses WHERE bible = ?1 AND chapter = ?2 ORDER BY row, start, rowid")?;
        let rows: Vec<(i64, i64, u16, u16)> = find.query_map(params![bible as i64, chapter], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
        for runs in rows.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
            for verse in runs.iter().flat_map(|run| run.2..=run.3).take(MOST_VERSES) {
                books.entry(verse).or_default().insert(runs[0].0 >> BOOK_BITS);
            }
        }
        Ok(books.into_iter().map(|(verse, books)| (verse, books.len())).collect())
    }

    /// The passages that the most books quote, with the number of books that `citing` finds for each. No two of them share a verse.
    pub fn most_quoted(&self, most: usize) -> rusqlite::Result<Vec<(Passage, usize)>> {
        let mut find = self.conn.prepare_cached(&format!(
            "WITH often AS (
                SELECT bible, chapter, first, last, count(DISTINCT row >> {BOOK_BITS}) AS books FROM verses GROUP BY bible, chapter, first, last HAVING books > 1 ORDER BY books DESC, bible, chapter, first LIMIT ?1
            )
            SELECT o.bible, o.chapter, o.first, o.last, count(DISTINCT v.row >> {BOOK_BITS}) AS books FROM often o
            JOIN verses v ON v.bible = o.bible AND v.chapter = o.chapter AND v.last >= o.first AND v.first <= o.last
            GROUP BY o.bible, o.chapter, o.first, o.last ORDER BY books DESC, o.bible, o.chapter, o.first"
        ))?;
        let ranked = find.query_map([4 * most as i64], |r| {
            let (first, last): (u16, u16) = (r.get(2)?, r.get(3)?);
            Ok((Passage { book: r.get::<_, i64>(0)? as usize, chapter: r.get(1)?, verses: (first..=last).collect() }, r.get::<_, i64>(4)? as usize))
        })?;
        let mut list: Vec<(Passage, usize)> = Vec::with_capacity(most);
        for entry in ranked {
            let (passage, books) = entry?;
            let listed = list.iter().any(|(p, _)| p.book == passage.book && p.chapter == passage.chapter && p.verses.iter().any(|v| passage.verses.contains(v)));
            if !listed && list.len() < most {
                list.push((passage, books));
            }
        }
        Ok(list)
    }

    /// Merges the full-text index into one piece without the rows of the books that went, which slow down each search. This writes all of it again.
    pub fn optimize(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch("INSERT INTO blocks (blocks) VALUES ('optimize'); PRAGMA application_id = 0;")
    }

    fn head(&self, book: BookId, chapter: i64, block: i64) -> rusqlite::Result<String> {
        let title = self
            .conn
            .prepare_cached("SELECT title FROM heads WHERE book = ?1 AND (chapter < ?2 OR (chapter = ?2 AND block <= ?3)) ORDER BY chapter DESC, block DESC LIMIT 1")?
            .query_row([book, chapter, block], |r| r.get(0))
            .optional()?;
        Ok(title.unwrap_or_default())
    }

    /// The block and the text of a quotation, which is in the chapter of its reference.
    fn quotation(&self, row: i64) -> rusqlite::Result<(usize, String)> {
        self.conn.prepare_cached("SELECT block, text FROM blocks WHERE rowid = ?1")?.query_row([row], |r| Ok((r.get::<_, i64>(0)? as usize, r.get(1)?)))
    }

    /// The books that the index does not have in their present size.
    fn missing<'a>(&self, books: &'a [Listed]) -> rusqlite::Result<Vec<&'a Listed>> {
        let known = self.sizes()?;
        Ok(books.iter().filter(|b| known.get(&b.id) != Some(&b.size)).collect())
    }
}

/// Brings the index level with the books of the library: it reads the new and changed books, and forgets the books that went.
/// A book that it cannot read, or that has no file, stays missing, so that the next update tries it again.
pub fn update(index: &TextIndex, root: &Path, books: &[Listed], tell: &dyn Fn(Progress)) -> rusqlite::Result<()> {
    let listed: FastSet<BookId> = books.iter().map(|b| b.id).collect();
    let gone: Vec<BookId> = index.sizes()?.into_keys().filter(|id| !listed.contains(id)).collect();
    if !gone.is_empty() {
        let tx = index.conn.unchecked_transaction()?;
        for id in gone {
            index.forget(id)?;
        }
        tx.commit()?;
    }
    let todo: Vec<&Listed> = index.missing(books)?.into_iter().filter(|listed| listed.file(root).exists()).collect();
    // The file counts the books added since the last `optimize`, so that many small additions, or a build that stopped, still lead to one.
    let mut loose = index.conn.query_row("PRAGMA application_id", [], |r| r.get::<_, i64>(0))? as usize;
    let mut progress = Progress { total: todo.len(), ..Progress::default() };
    if !todo.is_empty() {
        tell(progress);
    }
    for some in todo.chunks(AT_ONCE) {
        let parsed = par_map(some, |listed| Some((*listed, book::open(&listed.file(root)).ok()?)));
        for (listed, book) in &parsed {
            index.add(listed, book)?;
        }
        loose += parsed.len();
        index.conn.execute_batch(&format!("PRAGMA application_id = {loose}"))?;
        progress.done += some.len();
        tell(progress);
    }
    if loose * 4 > books.len() {
        index.optimize()?;
    }
    Ok(())
}

/// Keeps the index of one library level with it on a thread of its own.
pub struct Indexer {
    ask: Sender<Vec<Listed>>,
}

impl Indexer {
    pub fn start(file: PathBuf, root: PathBuf, tell: impl Fn(Progress) + Send + 'static) -> Indexer {
        let (ask, asked) = channel::<Vec<Listed>>();
        std::thread::spawn(move || {
            delete_other_versions(&file);
            let mut index = None;
            let mut level = None;
            let mut away: Vec<PathBuf> = Vec::new();
            let mut runs = 0;
            while let Ok(mut books) = asked.recv() {
                while let Ok(newer) = asked.try_recv() {
                    books = newer;
                }
                if level.as_ref() == Some(&books) && !away.iter().any(|file| file.exists()) {
                    continue;
                }
                index = index.or_else(|| TextIndex::open(&file).ok());
                let done = index.as_ref().is_some_and(|index| update(index, &root, &books, &tell).is_ok());
                let missing = index.as_ref().and_then(|index| index.missing(&books).ok()).unwrap_or_else(|| books.iter().collect());
                away = missing.iter().map(|listed| listed.file(&root)).filter(|file| !file.exists()).collect();
                runs += 1;
                tell(Progress { failed: missing.len(), runs, ..Progress::default() });
                level = done.then_some(books);
            }
        });
        Indexer { ask }
    }

    /// Asks for an index of these books. The same list runs again after a run that failed, or when the file of a book is back.
    pub fn keep(&self, books: Vec<Listed>) {
        let _ = self.ask.send(books);
    }
}

/// Deletes the indexes that other versions of Ribbon made for the same library.
fn delete_other_versions(file: &Path) {
    let Some((folder, name)) = file.parent().zip(file.file_name().and_then(|name| name.to_str())) else { return };
    let Some((library, _)) = name.split_once('-') else { return };
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(|other| other.starts_with(library) && !other.starts_with(name)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// An entry of the book's own contents page is one link to a later place. A heading can be one link too, but back to the contents.
fn is_contents_entry(block: &Block, at: (usize, usize)) -> bool {
    match block.links.as_slice() {
        [link] => link.range.len() >= block.text.trim().len() && link.to.is_some_and(|to| to > at),
        _ => false,
    }
}

/// A contents entry can point past the heading lines of its part. Those lines belong to the entry too.
fn heading_above(book: &Book, chapter: usize, mut block: usize) -> usize {
    let blocks = book.chapters.get(chapter).map_or(&[][..], |c| &c.blocks[..block.min(c.blocks.len())]);
    while block > 0 && blocks.get(block - 1).is_some_and(|b| matches!(b.kind, Kind::Heading(_))) {
        block -= 1;
    }
    block
}

fn rows_of(book: BookId) -> Range<i64> {
    book << BOOK_BITS..(book + 1) << BOOK_BITS
}

/// A reference counts as a citation when it names a verse and starts like a name: "John 3:16" and "1 Cor. 13:4" do, "acts 2" does not.
fn cites_verses(text: &str, passage: &Passage) -> bool {
    !passage.verses.is_empty() && text.starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit())
}

/// A block that holds little more than its reference follows the quotation it names.
fn quotes_alone(text: &str, reference: Range<usize>) -> bool {
    text.len() - reference.len() < 24
}

/// Turns the words into a query of the full-text index. Words must all be in one block. "Words in quotes" are a phrase,
/// a word with `-` before it must not be there, `OR` gives a second choice, and `pray*` is a word that starts with "pray".
fn expression(words: &str) -> Option<String> {
    let mut groups: Vec<(Vec<String>, Vec<String>)> = vec![(Vec::new(), Vec::new())];
    for word in search::words(words) {
        if word == "OR" {
            groups.push((Vec::new(), Vec::new()));
            continue;
        }
        let (without, word) = match word.strip_prefix('-') {
            Some(rest) if !rest.is_empty() => (true, rest),
            _ => (false, word.as_str()),
        };
        let Some(phrase) = phrase(word) else { continue };
        if let Some((with, not)) = groups.last_mut() {
            if without { not.push(phrase) } else { with.push(phrase) }
        }
    }
    let groups: Vec<String> = groups
        .into_iter()
        .filter(|(with, _)| !with.is_empty())
        .map(|(with, not)| not.iter().fold(format!("({})", with.join(" AND ")), |group, word| format!("{group} NOT {word}")))
        .collect();
    (!groups.is_empty()).then(|| groups.iter().map(|group| format!("({group})")).collect::<Vec<_>>().join(" OR "))
}

fn phrase(word: &str) -> Option<String> {
    let prefix = word.ends_with('*');
    let inner = word.trim_end_matches('*').trim_matches('"');
    inner.chars().any(char::is_alphanumeric).then(|| format!("\"{}\"{}", inner.replace('"', "\"\""), if prefix { "*" } else { "" }))
}

fn marked_hit(row: i64, chapter: i64, block: i64, through: i64, marked: &str, head: String) -> Hit {
    let (whole, found) = unmark(marked);
    let place = Place { chapter: chapter as usize, block: block as usize, offset: found.first().map_or(0, |m| m.start) };
    let (text, marks) = clip(&whole, &found);
    Hit { book: row >> BOOK_BITS, place, head, through: through as f32 / 1000.0, text, marks, found, opens: place }
}

fn unmark(marked: &str) -> (String, Vec<Range<usize>>) {
    let mut text = String::with_capacity(marked.len());
    let mut marks = Vec::new();
    let mut start = None;
    for c in marked.chars() {
        match c {
            '\u{1}' => start = Some(text.len()),
            '\u{2}' => marks.extend(start.take().map(|from| from..text.len())),
            c => text.push(c),
        }
    }
    (text, marks)
}

const BEFORE: usize = 80;
const LENGTH: usize = 260;

fn clip(text: &str, marks: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
    clip_to(text, marks, BEFORE, LENGTH)
}

/// A part of the text around the first mark, at most about `length` bytes, cut at spaces. The marks move with it, and a mark that is too long is cut too.
pub fn clip_to(text: &str, marks: &[Range<usize>], before: usize, length: usize) -> (String, Vec<Range<usize>>) {
    let first = marks.first().map_or(0, |m| m.start);
    let (mut from, mut to) = (0, text.len());
    if text.len() > length {
        from = floor(text, first.saturating_sub(before));
        if from > 0 {
            from += text[from..first].char_indices().find(|(_, c)| c.is_whitespace()).map_or(0, |(at, c)| at + c.len_utf8());
        }
        to = floor(text, (from + length).min(text.len()));
        if to < text.len() {
            let least = marks.first().map_or(from, |m| if m.end <= to { m.end } else { m.start });
            to = text[..to].rfind(char::is_whitespace).filter(|&at| at >= least).unwrap_or(to);
        }
    }
    let lead = if from > 0 { "…" } else { "" };
    let tail = if to < text.len() { "…" } else { "" };
    let clipped = format!("{lead}{}{tail}", text[from..to].replace('\n', " "));
    let marks = marks.iter().filter(|m| m.start >= from && m.start < to).map(|m| m.start - from + lead.len()..m.end.min(to) - from + lead.len()).collect();
    (clipped, marks)
}

fn floor(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{Block, Chapter, TocEntry};
    use crate::library::tests::{Scratch, scratch};

    fn index(name: &str) -> (Scratch, TextIndex) {
        let dir = scratch(name);
        let index = TextIndex::open(&dir.join("search.db")).unwrap();
        (dir, index)
    }

    fn book(chapters: &[(&str, &[&str])]) -> Book {
        let chapters: Vec<Chapter> = chapters
            .iter()
            .map(|(title, texts)| Chapter { title: title.to_string(), blocks: texts.iter().map(|text| Block { kind: Kind::Para, text: text.to_string(), ..Block::default() }).collect() })
            .collect();
        let toc = chapters.iter().enumerate().map(|(chapter, c)| TocEntry { title: c.title.clone(), chapter, block: 0, depth: 0 }).collect();
        Book { chapters, toc, ..Book::default() }
    }

    fn listed(id: BookId) -> Listed {
        Listed { id, path: format!("{id}.fb2"), size: 1 }
    }

    fn marked(hit: &Hit) -> Vec<&str> {
        hit.marks.iter().map(|m| &hit.text[m.clone()]).collect()
    }

    #[test]
    fn a_word_finds_its_other_forms_and_the_place_they_are_at() {
        let (_dir, index) = index("forms");
        let text = "A man who prays will see answers. Praying men are rare.";
        index.add(&listed(1), &book(&[("Chapter 1: The Call", &["Nothing here."]), ("Chapter 2: Prayer", &["Still nothing.", text])])).unwrap();
        let found = index.search("pray", 3).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].count, 1);
        let hit = &found[0].hits[0];
        assert_eq!(hit.place, Place { chapter: 1, block: 1, offset: text.find("prays").unwrap() });
        assert_eq!(marked(hit), ["prays", "Praying"]);
        assert_eq!(hit.found.iter().map(|m| &text[m.clone()]).collect::<Vec<_>>(), ["prays", "Praying"]);
        assert_eq!(hit.head, "Chapter 2, Prayer");
        assert!(hit.through > 0.0 && hit.through < 1.0);
    }

    #[test]
    fn phrases_exclusions_and_second_choices() {
        let (_dir, index) = index("phrases");
        let blocks = ["Enter by the narrow gate.", "The gate is wide and the way is narrow.", "Love is patient.", "Mercy triumphs over judgment."];
        index.add(&listed(1), &book(&[("One", &blocks)])).unwrap();
        let blocks_of = |words: &str| -> Vec<usize> { index.hits_in(1, words).unwrap().iter().map(|hit| hit.place.block).collect() };
        assert_eq!(blocks_of("narrow gate"), [0, 1]);
        assert_eq!(blocks_of("\"narrow gate\""), [0]);
        assert_eq!(blocks_of("“narrow gate”"), [0]);
        assert_eq!(blocks_of("gate -“is wide”"), [0]);
        assert_eq!(blocks_of("gate -wide"), [0]);
        assert_eq!(blocks_of("love OR mercy"), [2, 3]);
        assert_eq!(blocks_of("pati*"), [2]);
        assert_eq!(blocks_of("triumphs judgement"), Vec::<usize>::new());
    }

    #[test]
    fn odd_words_never_break_the_query() {
        let (_dir, index) = index("odd");
        index.add(&listed(1), &book(&[("One", &["Don't fear: \"only believe\" (Mark 5:36)."])])).unwrap();
        for words in ["", "\"", "*", "-", "OR", "OR OR", "-fear", "a\"b", "NEAR(fear", "fear AND", "(believe", "don't", "\"only believe", "- -"] {
            assert!(index.search(words, 3).is_ok(), "{words:?}");
        }
        assert_eq!(index.search("don't", 3).unwrap().len(), 1);
        assert_eq!(index.search("\"only believe", 3).unwrap().len(), 1);
        assert!(index.search("-fear", 3).unwrap().is_empty());
    }

    #[test]
    fn books_with_more_answers_come_first_with_their_best_answers() {
        let (_dir, index) = index("rank");
        index.add(&listed(1), &book(&[("One", &["Faith comes by hearing.", "Nothing."])])).unwrap();
        index.add(&listed(2), &book(&[("One", &["Faith.", "Faith and works.", "Faith, faith, faith.", "Works."])])).unwrap();
        let found = index.search("faith", 2).unwrap();
        assert_eq!(found.iter().map(|b| (b.book, b.count, b.hits.len())).collect::<Vec<_>>(), [(2, 3, 2), (1, 1, 1)]);
        assert_eq!(index.hits_in(2, "faith").unwrap().iter().map(|hit| hit.place.block).collect::<Vec<_>>(), [0, 1, 2]);
    }

    #[test]
    fn the_best_answer_comes_first_in_a_book_and_between_books_with_as_many() {
        let (_dir, index) = index("top");
        let long = "Faith comes by hearing, and hearing by the word.";
        index.add(&listed(1), &book(&[("One", &[long, "Faith and works."])])).unwrap();
        index.add(&listed(2), &book(&[("One", &[long, "Faith."])])).unwrap();
        let found = index.search("faith", 2).unwrap();
        assert_eq!(found.iter().map(|b| (b.book, b.hits.iter().map(|hit| hit.place.block).collect())).collect::<Vec<(BookId, Vec<usize>)>>(), [(2, vec![1, 0]), (1, vec![1, 0])]);
    }

    #[test]
    fn the_contents_page_is_not_an_answer_but_a_heading_is() {
        use crate::book::html::Link;
        let (_dir, index) = index("contents");
        let mut book = book(&[("Contents", &["Chapter 2: Seeing Visions"]), ("Chapter 2: Seeing Visions", &["Chapter 2: Seeing Visions", "Visions come at night."])]);
        let link = |text: &str, to| vec![Link { range: 0..text.len(), href: "#".into(), to: Some(to) }];
        book.chapters[0].blocks[0].links = link("Chapter 2: Seeing Visions", (1, 0));
        book.chapters[1].blocks[0].links = link("Chapter 2: Seeing Visions", (0, 0));
        index.add(&listed(1), &book).unwrap();
        assert_eq!(index.hits_in(1, "visions").unwrap().iter().map(|hit| (hit.place.chapter, hit.place.block)).collect::<Vec<_>>(), [(1, 0), (1, 1)]);
    }

    #[test]
    fn a_heading_belongs_to_the_part_it_opens() {
        let (_dir, index) = index("heads");
        let mut book = book(&[("Chapter 8: Christ", &["Loyal to the end."]), ("Chapter 9: The Father", &["Chapter 9", "The Father", "A loyal father."])]);
        book.chapters[1].blocks[0].kind = Kind::Heading(2);
        book.chapters[1].blocks[1].kind = Kind::Heading(3);
        book.toc[1].block = 2;
        index.add(&listed(1), &book).unwrap();
        let heads: Vec<String> = index.hits_in(1, "loyal OR father").unwrap().into_iter().map(|hit| hit.head).collect();
        assert_eq!(heads, ["Chapter 8, Christ", "Chapter 9, The Father", "Chapter 9, The Father"]);
    }

    #[test]
    fn all_places_have_the_headings_that_the_best_places_have() {
        let (_dir, index) = index("same-heads");
        let mut book = book(&[("", &["The sea."]), ("One", &["The sea.", "The sea.", "The sea."]), ("Two", &["The sea."])]);
        book.toc = [("One", 1, 1), ("Part of One", 1, 1), ("Two", 2, 0)].map(|(title, chapter, block)| TocEntry { title: title.into(), chapter, block, depth: 0 }).into();
        index.add(&listed(1), &book).unwrap();
        index.add(&listed(2), &book).unwrap();
        let mut best = index.search("sea", 9).unwrap().remove(1).hits;
        best.sort_by_key(|hit| hit.place);
        assert_eq!(best.iter().map(|hit| hit.head.as_str()).collect::<Vec<_>>(), ["", "", "Part of One", "Part of One", "Two"]);
        assert_eq!(index.hits_in(2, "sea").unwrap(), best);
    }

    #[test]
    fn a_long_block_is_cut_around_its_first_answer() {
        let (_dir, index) = index("clip");
        let text = format!("{} The anointing makes the difference. {}", "word ".repeat(60), "after ".repeat(60));
        index.add(&listed(1), &book(&[("One", &[&text])])).unwrap();
        let hit = &index.search("anointing", 1).unwrap()[0].hits[0];
        assert!(hit.text.starts_with("…word") && hit.text.ends_with("after…"), "{}", hit.text);
        assert!(hit.text.len() < 300);
        assert_eq!(marked(hit), ["anointing"]);
        assert_eq!(&text[hit.place.offset..hit.place.offset + 9], "anointing");

        let phrase = "whenever hypos ".repeat(20);
        let text = format!("{}{phrase}then to sea.", "word ".repeat(60));
        index.add(&listed(1), &book(&[("One", &[&text])])).unwrap();
        let hit = &index.search(&format!("\"{phrase}\""), 1).unwrap()[0].hits[0];
        let shown = marked(hit)[0];
        assert!(hit.text == format!("…{}{shown}…", "word ".repeat(15)) && (shown.ends_with("hypos") || shown.ends_with("whenever")), "{}", hit.text);
    }

    #[test]
    fn the_index_follows_books_that_come_change_and_go() {
        const FB2: &str = "<FictionBook><description><title-info><book-title>T</book-title></title-info></description><body><section><p>WORDS</p></section></body></FictionBook>";
        let root = scratch("follow");
        let index = TextIndex::open(&root.join("search.db")).unwrap();
        let write = |name: &str, words: &str| -> Listed {
            std::fs::write(root.join(name), FB2.replace("WORDS", words)).unwrap();
            Listed { id: name.len() as BookId, path: name.into(), size: std::fs::metadata(root.join(name)).unwrap().len() }
        };
        let (a, b) = (write("a.fb2", "The shepherd leads."), write("bb.fb2", "The shepherd feeds."));
        let mut told = std::cell::RefCell::new(Vec::new());
        std::fs::rename(root.join("bb.fb2"), root.join("away")).unwrap();
        update(&index, &root, std::slice::from_ref(&b), &|_| {}).unwrap();
        assert!(index.sizes().unwrap().is_empty(), "a book with no file waits for it");
        std::fs::rename(root.join("away"), root.join("bb.fb2")).unwrap();
        update(&index, &root, &[a.clone(), b.clone()], &|p| told.borrow_mut().push(p)).unwrap();
        assert_eq!(told.get_mut().last(), Some(&Progress { done: 2, total: 2, ..Progress::default() }));
        assert_eq!(index.search("shepherd", 1).unwrap().len(), 2);

        let a = write("a.fb2", "The sheep follow the voice they know.");
        update(&index, &root, &[a.clone(), b.clone()], &|_| {}).unwrap();
        assert_eq!(index.search("shepherd", 1).unwrap().iter().map(|found| found.book).collect::<Vec<_>>(), [b.id]);
        assert_eq!(index.search("sheep", 1).unwrap().iter().map(|found| found.book).collect::<Vec<_>>(), [a.id]);

        update(&index, &root, &[a.clone()], &|_| {}).unwrap();
        assert!(index.search("shepherd", 1).unwrap().is_empty());
        assert_eq!(index.sizes().unwrap().len(), 1);
        told.get_mut().clear();
        update(&index, &root, &[a], &|p| told.borrow_mut().push(p)).unwrap();
        assert!(told.get_mut().is_empty());
    }

    #[test]
    fn a_book_or_an_index_that_cannot_be_read_is_told_and_tried_again() {
        const FB2: &str = "<FictionBook><body><section><p>The shepherd leads.</p></section></body></FictionBook>";
        let root = scratch("tried");
        let file = root.join("search.db");
        let (told, tells) = channel();
        let indexer = Indexer::start(file.clone(), root.to_path_buf(), move |progress| told.send(progress).unwrap());
        let end_of_run = || loop {
            let progress: Progress = tells.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            if progress.total == 0 {
                return (progress.runs, progress.failed);
            }
        };
        let mut book = Listed { id: 1, path: "old/a.fb2".into(), size: FB2.len() as u64 };

        std::fs::create_dir(&file).unwrap();
        indexer.keep(vec![book.clone()]);
        assert_eq!(end_of_run(), (1, 1));
        std::fs::remove_dir(&file).unwrap();
        indexer.keep(vec![book.clone()]);
        assert_eq!(end_of_run(), (2, 1));
        assert!(TextIndex::open(&file).unwrap().sizes().unwrap().is_empty());

        std::fs::write(root.join("a.fb2"), FB2).unwrap();
        book.path = "a.fb2".into();
        indexer.keep(vec![book.clone()]);
        assert_eq!(end_of_run(), (3, 0));
        assert_eq!(TextIndex::open(&file).unwrap().search("shepherd", 1).unwrap().len(), 1);

        let books = vec![book, Listed { id: 2, path: "b.fb2".into(), size: FB2.len() as u64 }];
        indexer.keep(books.clone());
        assert_eq!(end_of_run(), (4, 1));
        std::fs::write(root.join("b.fb2"), FB2).unwrap();
        indexer.keep(books);
        assert_eq!(end_of_run(), (5, 0), "the file of a book is back");
    }

    #[test]
    fn only_the_other_versions_of_the_same_index_go() {
        let folder = scratch("versions");
        for name in ["aa.db", "aa.db-wal", "aa-2.db", "aa-3.db", "aa-3.db-wal", "aa-30.db", "bb.db", "bb-2.db"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        delete_other_versions(&folder.join("aa-3.db"));
        let mut left: Vec<_> = std::fs::read_dir(&*folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["aa-3.db", "aa-3.db-wal", "bb-2.db", "bb.db"]);
    }

    #[test]
    fn a_search_answers_while_books_go() {
        let dir = scratch("race");
        let file = dir.join("search.db");
        let index = TextIndex::open(&file).unwrap();
        let blocks: Vec<String> = (0..60).map(|i| format!("Faith number {i}.")).collect();
        let blocks: Vec<&str> = blocks.iter().map(String::as_str).collect();
        for id in 1..40 {
            index.add(&listed(id), &book(&[("One", &blocks)])).unwrap();
        }
        std::thread::scope(|scope| {
            let going = scope.spawn(|| {
                let index = TextIndex::open(&file).unwrap();
                (1..40).for_each(|id| index.forget(id).unwrap());
            });
            while !going.is_finished() {
                index.search("faith", 3).unwrap();
            }
        });
        assert!(index.search("faith", 3).unwrap().is_empty());
    }

    #[test]
    fn a_list_of_verses_keeps_its_gaps() {
        let (_dir, index) = index("gaps");
        index.add(&listed(1), &book(&[("One", &["Read 1 Kings 1:5, 7 again, and then John 3:20 in the evening."])])).unwrap();
        let labels = |words: &str| -> Vec<String> { index.citing(&reference::whole(words).unwrap()).unwrap().iter().map(|c| c.passage.label()).collect() };
        for words in ["1 Kings 1", "1 Kings 1:5", "1 Kings 1:7", "1 Kings 1:6-9", "John 3:20"] {
            assert_eq!(labels(words).len(), 1, "{words}");
        }
        assert_eq!(labels("1 Kings 1:7"), ["1 Kings 1:5, 7"]);
        assert!(labels("1 Kings 1:6").is_empty() && labels("John 3:16, 36").is_empty());
        assert_eq!(index.quoted(reference::find("1 Kings 1").unwrap().book, 1).unwrap(), [(5, 1), (7, 1)]);
    }

    #[test]
    fn a_reference_to_many_chapters_is_one_citation_in_each() {
        let (_dir, index) = index("chapters");
        let quotation = "For all have sinned, and come short of the glory of God.";
        let list = "Rom. 3:23; 6:23; 3:25; 8:1; 10:9; 12:1";
        index.add(&listed(1), &book(&[("One", &[quotation, list, "Read Rom. 5:8; 5:10; 6:4 before you go on with the rest of this page."])])).unwrap();
        let cites = |words: &str| -> Vec<(String, String, Vec<String>)> {
            let cites = index.citing(&reference::whole(words).unwrap()).unwrap();
            cites.iter().map(|c| (c.passage.label(), c.hit.text.clone(), marked(&c.hit).iter().map(|m| m.to_string()).collect())).collect()
        };
        assert_eq!(cites("Romans 3:25"), [("Romans 3:23, 25".to_string(), quotation.to_string(), vec![])]);
        assert_eq!(cites("Romans 12:1"), [("Romans 12:1".to_string(), quotation.to_string(), vec![])]);
        let read = cites("Romans 5:10");
        assert_eq!((read.len(), read[0].0.as_str(), &read[0].2[..]), (1, "Romans 5:8, 10", &["Rom. 5:8; 5:10".to_string()][..]));
    }

    #[test]
    fn a_heading_has_no_quotation_and_is_none() {
        let (_dir, index) = index("headings");
        let mut book = book(&[("One", &["He went home."]), ("Two", &["John 3:16", "John 3:17", "For God sent not his Son to condemn.", "John 3:18", "John 3:19"])]);
        book.chapters[1].blocks[0].kind = Kind::Heading(2);
        index.add(&listed(1), &book).unwrap();
        let cites = index.citing(&reference::find("John 3").unwrap()).unwrap();
        assert_eq!(cites.iter().map(|c| (c.hit.text.as_str(), c.hit.marks.len())).collect::<Vec<_>>(), [("John 3:16", 1), ("John 3:17", 1), ("For God sent not his Son to condemn.", 0), ("John 3:19", 1)]);
    }

    #[test]
    fn a_first_build_that_stops_still_ends_in_one_piece() {
        let root = scratch("pieces");
        let index = TextIndex::open(&root.join("search.db")).unwrap();
        let books: Vec<Listed> = (1..=11).map(listed).collect();
        for book in &books {
            std::fs::write(root.join(&book.path), "<FictionBook><body><section><p>The shepherd leads.</p></section></body></FictionBook>").unwrap();
        }
        let pieces = || index.conn.query_row("SELECT count(DISTINCT segid) FROM blocks_idx", [], |r| r.get::<_, i64>(0)).unwrap();
        let stop = std::panic::AssertUnwindSafe(|| update(&index, &root, &books[..10], &|p| assert!(p.done < 10, "the app stops")));
        assert!(std::panic::catch_unwind(stop).is_err());
        assert!(pieces() > 1);
        update(&index, &root, &books[..10], &|_| {}).unwrap();
        assert_eq!(pieces(), 1);
        update(&index, &root, &books, &|_| {}).unwrap();
        assert_eq!(pieces(), 2);
        assert_eq!(index.search("shepherd", 1).unwrap().len(), 11);
    }

    #[test]
    fn a_verse_is_cited_with_the_quotation_before_it() {
        let (_dir, index) = index("verses");
        let quotation = "Verily, verily, I say unto you, He that believeth on me, the works that I do shall he do also.";
        let blocks = [quotation, "John 14:12", "As Jesus said in John 14:13, ask in my name.", "acts 2:4 is not a citation, nor is Acts 2 alone."];
        index.add(&listed(7), &book(&[("Chapter 3: Greater Works", &blocks)])).unwrap();
        let john = reference::find("John 14").unwrap();
        let cites = index.citing(&john).unwrap();
        assert_eq!(cites.iter().map(|c| (c.passage.label(), c.hit.place.block, c.hit.text.as_str())).collect::<Vec<_>>(), [
            ("John 14:12".to_string(), 1, quotation),
            ("John 14:13".to_string(), 2, blocks[2]),
        ]);
        assert_eq!(marked(&cites[1].hit), ["John 14:13"]);
        assert_eq!(cites[0].hit.head, "Chapter 3, Greater Works");
        assert_eq!(cites.iter().map(|c| c.hit.opens.block).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(index.citing(&reference::find("John 14:13").unwrap()).unwrap().len(), 1);
        assert!(index.citing(&reference::find("Acts 2").unwrap()).unwrap().is_empty());
        index.add(&listed(8), &book(&[("One", &["See John 14:12-14."])])).unwrap();
        assert_eq!(index.quoted(john.book, 14).unwrap(), [(12, 2), (13, 2), (14, 1)]);

        let mut apart = book(&[("One", &["He went home."]), ("Two", &["John 14:12", quotation, "", "John 14:12"])]);
        apart.chapters[1].blocks[2].kind = Kind::Break;
        index.add(&listed(7), &apart).unwrap();
        let opens: Vec<_> = index.citing(&john).unwrap().iter().filter(|c| c.hit.book == 7).map(|c| (c.hit.text.clone(), c.hit.opens.chapter, c.hit.opens.block)).collect();
        assert_eq!(opens, [("John 14:12".to_string(), 1, 0), (quotation.to_string(), 1, 1)]);
    }

    #[test]
    fn a_long_quotation_counts_for_its_first_verses() {
        let (_dir, index) = index("long");
        index.add(&listed(1), &book(&[("One", &["Read Psalm 37:1-40, then Psalm 119:1-176 and Psalm 78:1-39, 41, 43."])])).unwrap();
        for (chapter, last) in [(37, 40), (119, 40), (78, 41)] {
            let counted = index.quoted(reference::find("Psalm 119").unwrap().book, chapter).unwrap();
            assert_eq!((counted.len(), counted.last()), (40, Some(&(last, 1))), "{chapter}");
        }
    }

    #[test]
    fn the_most_quoted_verses_count_books_and_share_no_verse() {
        let (_dir, index) = index("most");
        let quotes: [&[&str]; 4] = [
            &["See John 14:12.", "See Acts 2:4.", "See Acts 2:4 again.", "See Luke 1:1.", "See Luke 1:1 again."],
            &["See John 14:12.", "See John 14:12-14."],
            &["See John 14:12-14.", "See Acts 2:4."],
            &["See John 14:13.", "See Mark 1:1."],
        ];
        for (id, blocks) in (1..).zip(quotes) {
            index.add(&listed(id), &book(&[("One", blocks)])).unwrap();
        }
        let list = |most| index.most_quoted(most).unwrap().into_iter().map(|(passage, books)| (passage.label(), books)).collect::<Vec<_>>();
        assert_eq!(list(5), [("John 14:12–14".to_string(), 4), ("Acts 2:4".to_string(), 2)]);
        assert_eq!(list(1).len(), 1);
    }
}