//! The library the design boards show, built in a scratch folder so each screen can be
//! rendered headless and checked against its board.

use crate::book::{Book, Chapter, Meta, TocEntry, html};
use crate::fetch::Match;
use crate::library::Library;
use crate::library::db::{Bookmark, Highlight, Place, Reading, Status, Stroke, Tint};
use crate::reader::{Bar, Layout, Panel, Paper, Picked, Reader, Step};
use crate::state::{App, Nav, Screen};
use std::path::{Path, PathBuf};

/// Reads each book file in a folder and one level down, and prints what the reader makes of
/// it: a line of counts for each book, with tabs between them. `dump` also prints the blocks
/// of the books that have that text in their file names.
pub fn survey(folder: &Path, dump: Option<&str>) {
    let list = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let mut files: Vec<PathBuf> = list(folder).into_iter().flat_map(|p| if p.is_dir() { list(&p) } else { vec![p] }).filter(|p| crate::book::format_of(p).is_some()).collect();
    files.sort();
    println!("file\tchapters\tblocks\twords\tindented\tpictures\theadings\tquotes\tsmall\tcentre\tright\tbold\tlists\t.A\taA\ta1A");
    for file in files {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let book = match crate::book::open(&file) {
            Ok(book) => book,
            Err(e) => {
                println!("{name}\tERROR {e}");
                continue;
            }
        };
        let blocks: Vec<&html::Block> = book.chapters.iter().flat_map(|c| &c.blocks).collect();
        let count = |test: &dyn Fn(&html::Block) -> bool| blocks.iter().filter(|b| test(b)).count();
        let bold = |b: &html::Block| b.kind == html::Kind::Para && b.marks.len() == 1 && b.marks[0].bold && b.marks[0].range == (0..b.text.len());
        // Letters that run together where the file lost a space: "end.Next", "theLord", "word12Next".
        let joined = |test: fn(char, char, char) -> bool| blocks.iter().map(|b| b.text.chars().collect::<Vec<_>>().windows(3).filter(|w| test(w[0], w[1], w[2])).count()).sum::<usize>();
        println!(
            "{name}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            book.chapters.len(),
            blocks.len(),
            book.words(),
            book.indented,
            count(&|b| b.kind == html::Kind::Image),
            count(&|b| matches!(b.kind, html::Kind::Heading(_))),
            count(&|b| b.kind == html::Kind::Quote),
            count(&|b| b.small),
            count(&|b| b.align == html::Align::Center),
            count(&|b| b.align == html::Align::End),
            count(&bold),
            count(&|b| b.text.starts_with("• ")),
            joined(|a, b, c| a.is_lowercase() && matches!(b, '.' | '!' | '?') && c.is_uppercase()),
            joined(|a, b, c| a.is_lowercase() && b.is_lowercase() && c.is_uppercase()),
            joined(|a, b, c| a.is_alphabetic() && b.is_ascii_digit() && c.is_uppercase()),
        );
        if dump.is_some_and(|text| name.contains(text)) {
            for (chapter, block) in book.chapters.iter().enumerate().flat_map(|(i, c)| c.blocks.iter().map(move |b| (i, b))) {
                let marks: String = block.marks.iter().map(|m| format!(" {}{}{}..{}", if m.bold { "b" } else { "" }, if m.italic { "i" } else { "" }, m.range.start, m.range.end)).collect();
                let marker = if block.marker > 0 { format!(" m{}", block.marker) } else { String::new() };
                println!("  {chapter} {:?} {:?}{}{}{marker}{marks} | {}", block.kind, block.align, if block.small { " small" } else { "" }, if block.paragraph { " p" } else { "" }, block.text.chars().take(150).collect::<String>().replace('\n', "⏎"));
            }
        }
    }
}

const DAY: i64 = 86_400;
/// Noon on 14 March 2026.
const NOW: i64 = 1_773_489_600;

struct Seed {
    title: &'static str,
    author: &'static str,
    series: (&'static str, f64),
    tags: &'static str,
    rating: u8,
    format: &'static str,
    source: &'static str,
    shelf: &'static str,
    cover: &'static str,
    status: Status,
    progress: f64,
    /// Days since the book was last open; 0 for never.
    opened: i64,
}

const fn seed(title: &'static str, author: &'static str, tags: &'static str, rating: u8, format: &'static str, source: &'static str, shelf: &'static str, cover: &'static str, status: Status, progress: f64, opened: i64) -> Seed {
    Seed { title, author, series: ("", 0.0), tags, rating, format, source, shelf, cover, status, progress, opened }
}

const fn in_series(mut s: Seed, name: &'static str, number: f64) -> Seed {
    s.series = (name, number);
    s
}

const PG: &str = "Project Gutenberg";
const SE: &str = "Standard Ebooks";
const RUSSIANS: &str = "The Russians";
const SEA: &str = "Sea stories";
const PHILOSOPHY: &str = "Philosophy";
const STRANGE: &str = "Short and strange";
use Status::{Finished, Reading as Now, Want};

/// Newest first, as the table lists them.
const BOOKS: [Seed; 24] = [
    seed("anna karenina", "Tolstoy, Leo", "", 0, "mobi", "", RUSSIANS, "", Want, 0.0, 0),
    seed("crime and punishment", "Dostoevsky", "", 0, "mobi", "", RUSSIANS, "", Want, 0.0, 0),
    seed("the warden", "Trollope", "", 0, "epub", "", STRANGE, "", Want, 0.0, 0),
    seed("Moby-Dick", "Herman Melville", "sea, classics", 5, "epub", SE, SEA, "moby", Now, 0.025, 1),
    seed("Middlemarch", "George Eliot", "classics, England", 5, "mobi", PG, PHILOSOPHY, "middlemarch", Now, 0.32, 2),
    seed("Meditations", "Marcus Aurelius", "philosophy, Stoics", 4, "epub", SE, PHILOSOPHY, "meditations", Now, 0.61, 3),
    seed("Mrs Dalloway", "Virginia Woolf", "modernism, London", 4, "azw3", "Kindle", STRANGE, "dalloway", Want, 0.0, 4),
    seed("Frankenstein", "Mary Shelley", "gothic, classics", 4, "epub", PG, SEA, "frankenstein", Finished, 1.0, 5),
    in_series(seed("The Iliad", "Homer", "epic, Greece", 4, "epub", SE, SEA, "iliad", Finished, 1.0, 40), "Epic Cycle", 1.0),
    in_series(seed("The Odyssey", "Homer", "epic, Greece", 5, "epub", SE, SEA, "odyssey", Want, 0.0, 10), "Epic Cycle", 2.0),
    in_series(seed("Barchester Towers", "Anthony Trollope", "classics, England", 4, "epub", SE, PHILOSOPHY, "barchester", Finished, 1.0, 41), "Barsetshire", 2.0),
    seed("Walden", "Henry David Thoreau", "essays, nature", 4, "epub", SE, PHILOSOPHY, "walden", Finished, 1.0, 7),
    seed("Dubliners", "James Joyce", "stories, Ireland", 4, "fb2", PG, STRANGE, "dubliners", Want, 0.0, 8),
    seed("Jane Eyre", "Charlotte Brontë", "gothic, classics", 5, "epub", PG, "", "eyre", Finished, 1.0, 9),
    seed("Dracula", "Bram Stoker", "gothic", 3, "epub", PG, SEA, "dracula", Want, 0.0, 11),
    seed("Leaves of Grass", "Walt Whitman", "poetry", 3, "epub", SE, PHILOSOPHY, "leaves", Want, 0.0, 12),
    seed("Heart of Darkness", "Joseph Conrad", "sea, classics", 4, "azw3", "Kindle", SEA, "darkness", Finished, 1.0, 13),
    in_series(seed("Swann’s Way", "Marcel Proust", "France, modernism", 4, "epub", PG, STRANGE, "", Want, 0.0, 6), "In Search of Lost Time", 1.0),
    seed("War and Peace", "Leo Tolstoy", "Russia, classics", 5, "epub", SE, RUSSIANS, "", Finished, 1.0, 50),
    seed("The Brothers Karamazov", "Fyodor Dostoevsky", "Russia, classics", 5, "epub", SE, RUSSIANS, "", Finished, 1.0, 51),
    seed("Dead Souls", "Nikolai Gogol", "Russia, satire", 5, "epub", PG, RUSSIANS, "", Finished, 1.0, 52),
    seed("Fathers and Sons", "Ivan Turgenev", "Russia", 4, "epub", SE, RUSSIANS, "", Finished, 1.0, 53),
    seed("Notes from Underground", "Fyodor Dostoevsky", "Russia", 5, "epub", SE, RUSSIANS, "", Finished, 1.0, 54),
    seed("The Death of Ivan Ilyich", "Leo Tolstoy", "Russia, stories", 5, "epub", SE, RUSSIANS, "", Finished, 1.0, 55),
];

/// (book, quote, note, label, page, days ago), newest first within a book.
const QUOTES: [(&str, &str, &str, &str, u32, i64); 7] = [
    ("Moby-Dick", "Posted like silent sentinels all around the town, stand thousands upon thousands of mortal men fixed in ocean reveries.", "Everyone ends up at the water. Compare the pulpit in chapter 8.", "Chapter 1, Loomings", 23, 2),
    ("Moby-Dick", "Yes, as every one knows, meditation and water are wedded for ever.", "", "Chapter 1, Loomings", 24, 2),
    ("Moby-Dick", "It is not down in any map; true places never are.", "", "Chapter 12, Biographical", 86, 12),
    ("Middlemarch", "If we had a keen vision and feeling of all ordinary human life, it would be like hearing the grass grow and the squirrel’s heart beat, and we should die of that roar which lies on the other side of silence.", "", "Chapter 20", 181, 18),
    ("Middlemarch", "It is a narrow mind which cannot look at a subject from various points of view.", "", "Chapter 7", 62, 23),
    ("Meditations", "No longer talk at all about the kind of man that a good man ought to be, but be such.", "", "Book 10", 142, 39),
    ("Meditations", "Look within. Within is the fountain of good, and it will ever bubble up, if thou wilt ever dig.", "", "Book 7", 98, 41),
];

/// How many highlights each book has in all. The three books the board shows have the quotes
/// above and no more, so the page lines up with the board; the other six hold the rest of the 87.
const COUNTS: [(&str, usize); 9] = [("Moby-Dick", 3), ("Middlemarch", 2), ("Meditations", 2), ("Walden", 16), ("Frankenstein", 14), ("Jane Eyre", 15), ("Heart of Darkness", 13), ("The Iliad", 12), ("Dubliners", 10)];

fn scratch() -> PathBuf {
    let home = std::env::temp_dir().join(format!("ribbon-demo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    home
}

fn base() -> App {
    let mut app = App::blank(scratch());
    app.demo = true;
    app.now = NOW;
    app
}

pub fn first_run(s: &mut App) {
    *s = base();
}

pub fn empty(s: &mut App) {
    *s = base();
    s.create_library();
}

pub fn covers(s: &mut App) {
    *s = base();
    s.create_library();
    if let Some(lib) = &s.lib {
        stock(lib);
    }
    s.refresh();
}

pub fn table(s: &mut App) {
    covers(s);
    s.table = true;
    s.selected = s.data.books.iter().filter(|b| b.rating == 0).map(|b| b.id).collect();
}

pub fn highlights(s: &mut App) {
    covers(s);
    s.nav = Nav::Highlights;
}

/// The front matter and the first chapters of Moby-Dick, each file after a comment that names it.
const MOBY: &str = include_str!("../fixtures/moby-dick.html");

fn moby(title: &str, author: &str) -> Book {
    let mut book = Book { meta: Meta { title: title.into(), author: author.into(), language: "en".into(), ..Meta::default() }, indented: true, ..Book::default() };
    for part in MOBY.split("\n<!-- ").skip(1) {
        let Some((name, markup)) = part.split_once(" -->") else { continue };
        let mut blocks = html::blocks(markup).blocks;
        let Some(head) = blocks.first_mut() else { continue };
        // The boards number the chapters in figures and end each title with a full stop.
        let named = head.text.split_once('\n').map(|(_, name)| name.to_string());
        let entry = match (name.strip_prefix("chapter-"), named) {
            (Some(number), Some(name)) => {
                head.text = format!("Chapter {number}\n{name}.");
                format!("Chapter {number}: {name}")
            }
            _ => head.text.lines().next().unwrap_or_default().to_string(),
        };
        book.toc.push(TocEntry { title: entry, chapter: book.chapters.len(), block: 0, depth: 0 });
        book.chapters.push(Chapter { title: String::new(), blocks });
    }
    book
}

/// Moby-Dick open at "Loomings", in the layout a board shows.
fn read(s: &mut App, layout: Layout) -> Option<&mut Reader> {
    covers(s);
    let row = s.data.books.iter().find(|b| b.title == "Moby-Dick").cloned()?;
    let book = moby(&row.title, &row.author);
    let chapter = book.toc.iter().position(|t| t.title.ends_with("Loomings"))?;
    let mut reader = Reader::new(s.lib.as_ref()?, row, book, Place { chapter, block: 0, offset: 0 }, None);
    reader.look.layout = layout;
    reader.retype();
    s.screen = Screen::Reader;
    s.reader = Some(reader);
    s.reader.as_mut()
}

/// The place of a phrase in the open chapter, and the place just after it.
fn find(r: &Reader, phrase: &str) -> Option<(Place, Place)> {
    let chapter = r.place.chapter;
    r.book.chapters[chapter].blocks.iter().enumerate().find_map(|(block, b)| {
        let offset = b.text.find(phrase)?;
        Some((Place { chapter, block, offset }, Place { chapter, block, offset: offset + phrase.len() }))
    })
}

pub fn reader(s: &mut App) {
    let now = NOW;
    let Some(r) = read(s, Layout::Pages) else { return };
    r.bookmarks.push(Bookmark { place: r.place, label: "Chapter 1, Loomings".into(), page: r.page_number(r.place) as u32, created: now, ..Bookmark::default() });
}

/// A book file of your own, open in the reader: `RIBBON_BOOK` names the file, `RIBBON_AT` a
/// contents entry or some words of the text to open at, and `RIBBON_LAYOUT=pages` the paged
/// layout.
pub fn book(s: &mut App) {
    empty(s);
    let Some(file) = std::env::var_os("RIBBON_BOOK").map(PathBuf::from) else { return };
    let at = std::env::var("RIBBON_AT").unwrap_or_default();
    if let Some(Err(e)) = s.lib.as_ref().map(|lib| lib.add(&file, "", NOW)) {
        eprintln!("{}: {e}", file.display());
        return;
    }
    s.refresh();
    let Some(lib) = &s.lib else { return };
    let Some(row) = s.data.books.first().cloned() else { return };
    let Ok(parsed) = crate::book::open(&lib.path_of(&row)) else { return };
    let entry = parsed.toc.iter().find(|t| !at.is_empty() && t.title.contains(&at)).map(|t| (t.chapter, t.block));
    let words = || parsed.chapters.iter().enumerate().find_map(|(chapter, c)| Some((chapter, c.blocks.iter().position(|b| !at.is_empty() && b.text.contains(&at))?)));
    let place = entry.or_else(words).map_or(Place::default(), |(chapter, block)| Place { chapter, block, offset: 0 });
    eprintln!("{}: {} chapters, {} contents entries, {} words, opens at {place:?}", row.title, parsed.chapters.len(), parsed.toc.len(), parsed.words());
    let mut reader = Reader::new(lib, row, parsed, place, None);
    if std::env::var("RIBBON_LAYOUT").is_ok_and(|l| l == "pages") {
        reader.look.layout = Layout::Pages;
        reader.retype();
    }
    s.reader = Some(reader);
    s.screen = Screen::Reader;
}

pub fn reader_scroll(s: &mut App) {
    let Some(r) = read(s, Layout::Scroll) else { return };
    // The board's column is half the room beside the panel: the wide margins.
    r.look.margins = Step::More;
    r.panel = Some(Panel::Contents);
    r.bar = Bar::Shown;
    r.retype();
    if let Some((start, end)) = find(r, "Posted like silent sentinels all around the town, stand thousands upon thousands of mortal men fixed in ocean reveries.") {
        // The number is one that the library's own highlights cannot have.
        r.highlights.push(Highlight { id: -1, start, end, note: "Everyone ends up at the water. Compare the pulpit in chapter 8.".into(), created: NOW - 2 * DAY, ..Highlight::default() });
        r.highlights.sort_by_key(|h| (h.start, h.end));
        r.go(Place { block: start.block - 1, offset: 0, ..start });
    }
    let chosen = "They must get just as nigh the water as they possibly can without falling in.";
    if let Some((start, end)) = find(r, chosen) {
        r.picked = Some(Picked { start, end, text: chosen.into() });
    }
}

/// The scroll layout with the Bible beside it: the verse that a reference names, and a
/// verse with a mark.
pub fn reader_bible(s: &mut App) {
    if read(s, Layout::Scroll).is_none() {
        return;
    }
    let (Some(lib), Some(r), Some(passage)) = (&s.lib, &mut s.reader, crate::bible::reference::find("Job 41:1")) else { return };
    r.bible.on = true;
    r.bible.go(&lib.db, passage);
    r.bible.picked = Some(crate::bible::Picked { first: 7, last: 7, text: String::new() });
    r.bible.mark(&lib.db, Some((Tint::Yellow, Stroke::Marker)));
    r.retype();
}

pub fn reader_night(s: &mut App) {
    let Some(r) = read(s, Layout::Pages) else { return };
    r.look.paper = Paper::Night;
    r.appearance = true;
    r.bar = Bar::Shown;
}

/// The library after a month of reading: some time on most days, in six books.
pub fn stats(s: &mut App) {
    covers(s);
    let Some(lib) = &s.lib else { return };
    let today = crate::library::db::day_of(NOW);
    let _ = lib.db.transaction(|db| {
        for (i, book) in s.data.books.iter().take(6).enumerate() {
            for ago in (0..30).filter(|ago| (ago * 7 + i * 3) % 5 < 3 - i.min(2)) {
                let seconds = (600 + ((ago * 37 + i * 11) % 9) * 420) as i64;
                db.add_reading(crate::library::db::Read { book: book.id, day: today - ago as i32, seconds, words: seconds * (215 + i as i64 * 12) / 60 })?;
            }
        }
        Ok(())
    });
    s.refresh();
    s.nav = Nav::Stats;
}

/// The statistics of one book, over the library's.
pub fn book_stats(s: &mut App) {
    stats(s);
    s.sheet = s.data.books.first().map(|book| crate::state::Sheet::Stats(book.id));
}

/// The three books with no metadata, looked up: two answered and one still searching.
pub fn fetch(s: &mut App) {
    table(s);
    let books: Vec<_> = s.data.books.iter().filter(|b| s.selected.contains(&b.id)).cloned().collect();
    let mut fetch = crate::fetch::Fetch::start(books, None, true);
    let covers = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/covers"));
    let anna = Match {
        source: crate::fetch::OPEN_LIBRARY,
        title: "Anna Karenina".into(),
        author: "Leo Tolstoy".into(),
        translator: "Constance Garnett".into(),
        published: "1878".into(),
        tags: vec!["Russia".into(), "classics".into()],
        description: "Anna Karenina, a married woman in St. Petersburg society, falls in love with Count Vronsky. Beside it runs the story of Levin, a landowner looking for a way to live.".into(),
        cover: std::fs::read(covers.join("karenina.jpg")).ok(),
        ..Match::default()
    };
    let second = Match { source: crate::fetch::GOODREADS, published: "1877".into(), cover: None, ..anna.clone() };
    let crime = Match { source: crate::fetch::OPEN_LIBRARY, title: "Crime and Punishment".into(), author: "Fyodor Dostoevsky".into(), cover: std::fs::read(covers.join("crime.jpg")).ok(), ..Match::default() };
    for (job, found) in fetch.jobs.iter_mut().zip([vec![anna, second], vec![crime]]) {
        job.found(found);
    }
    s.fetch = Some(fetch);
}

pub fn states(s: &mut App) {
    *s = base();
    s.screen = Screen::States;
    s.hover = Some("hover");
}

fn stock(lib: &Library) {
    let _ = lib.db.transaction(|db| {
        let source = db.add_column("Source").unwrap_or_default();
        for shelf in [SEA, RUSSIANS, PHILOSOPHY, STRANGE] {
            let _ = lib.add_shelf(shelf);
        }
        let covers = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/covers"));
        for (i, b) in BOOKS.iter().enumerate() {
            let meta = Meta {
                title: b.title.into(),
                author: b.author.into(),
                series: b.series.0.into(),
                series_index: b.series.1,
                tags: b.tags.split(", ").filter(|t| !t.is_empty()).map(String::from).collect(),
                ..Meta::default()
            };
            let folder = if b.shelf.is_empty() { String::new() } else { format!("{}/", b.shelf) };
            let path = format!("{folder}{}, {}.{}", b.title, b.author, b.format);
            let cover = std::fs::read(covers.join(format!("{}.jpg", b.cover))).ok();
            let size = if i == 0 { 2_580_000 } else { 2_540_000 };
            // The three books with no metadata came in this week; the rest are older.
            let added = NOW - if i < 3 { DAY } else { (40 + i as i64) * DAY };
            let Ok(id) = db.add_book(&path, b.format, &meta, (size, size as usize / 6), cover.as_deref(), added) else { continue };
            let _ = db.set_rating(id, b.rating);
            let _ = db.set_cell(id, source, b.source);
            if b.opened > 0 {
                let reading = if b.title == "Moby-Dick" {
                    Reading {
                        label: "Chapter 1, Loomings".into(),
                        excerpt: "…whenever it is a damp, drizzly November in my soul; whenever I find myself involuntarily pausing before coffin warehouses, and bringing up the rear of every funeral I meet".into(),
                        page: 22,
                        pages: 880,
                        minutes_left: 840,
                    }
                } else {
                    Reading::default()
                };
                let _ = db.save_place(id, Place::default(), b.progress, &reading, NOW - b.opened * DAY);
            }
            let _ = db.set_status(id, b.status);
            let total = COUNTS.iter().find(|c| c.0 == b.title).map_or(0, |c| c.1);
            let known: Vec<_> = QUOTES.iter().filter(|q| q.0 == b.title).collect();
            for n in 0..total {
                let highlight = match known.get(n) {
                    Some((_, text, note, label, page, ago)) => Highlight { book: id, text: (*text).into(), note: (*note).into(), label: (*label).into(), page: *page, created: NOW - ago * DAY, ..Highlight::default() },
                    // The rest stand in for passages further down the list; thirteen of them carry a note.
                    None => Highlight {
                        book: id,
                        text: format!("A passage marked in {}.", b.title),
                        note: if n % 6 == 3 { "A note on this passage.".into() } else { String::new() },
                        label: format!("Chapter {}", n + 1),
                        page: (n as u32 + 1) * 11,
                        created: NOW - (60 + n as i64) * DAY,
                        start: Place { chapter: n, block: 0, offset: 0 },
                        ..Highlight::default()
                    },
                };
                let _ = db.add_highlight(&highlight);
            }
        }
        let _ = db.save_search("Unread classics", "is:unread -tag:modernism");
        let _ = db.save_search("Five stars", "rating:5");
        let _ = db.save_search("Added this month", "added:month");
        Ok(())
    });
}
