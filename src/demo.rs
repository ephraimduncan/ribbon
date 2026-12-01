//! The library the design boards show, built in a scratch folder so each screen can be
//! rendered headless and checked against its board.

use crate::book::Meta;
use crate::library::Library;
use crate::library::db::{Highlight, Place, Reading, Status};
use crate::state::{App, Nav, Screen};
use std::path::PathBuf;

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

const LOOMINGS: &str = "<h2>Chapter 1<br/>Loomings.</h2>
<p>Call me Ishmael. Some years ago—never mind how long precisely—having little or no money in my purse, and nothing particular to interest me on shore, I thought I would sail about a little and see the watery part of the world. It is a way I have of driving off the spleen and regulating the circulation. Whenever I find myself growing grim about the mouth; whenever it is a damp, drizzly November in my soul; whenever I find myself involuntarily pausing before coffin warehouses, and bringing up the rear of every funeral I meet; and especially whenever my hypos get such an upper hand of me, that it requires a strong moral principle to prevent me from deliberately stepping into the street, and methodically knocking people’s hats off—then, I account it high time to get to sea as soon as I can. This is my substitute for pistol and ball. With a philosophical flourish Cato throws himself upon his sword; I quietly take to the ship. There is nothing surprising in this. If they but knew it, almost all men in their degree, some time or other, cherish very nearly the same feelings towards the ocean with me.</p>
<p>There now is your insular city of the Manhattoes, belted round by wharves as Indian isles by coral reefs—commerce surrounds it with her surf. Right and left, the streets take you waterward. Its extreme downtown is the battery, where that noble mole is washed by waves, and cooled by breezes, which a few hours previous were out of sight of land. Look at the crowds of water-gazers there.</p>
<p>Circumambulate the city of a dreamy Sabbath afternoon. Go from Corlears Hook to Coenties Slip, and from thence, by Whitehall, northward. What do you see?—Posted like silent sentinels all around the town, stand thousands upon thousands of mortal men fixed in ocean reveries. Some leaning against the spiles; some seated upon the pier-heads; some looking over the bulwarks of ships from China; some high aloft in the rigging, as if striving to get a still better seaward peep. But these are all landsmen; of week days pent up in lath and plaster—tied to counters, nailed to benches, clinched to desks. How then is this? Are the green fields gone? What do they here?</p>
<p>But look! here come more crowds, pacing straight for the water, and seemingly bound for a dive. Strange! Nothing will content them but the extremest limit of the land; loitering under the shady lee of yonder warehouses will not suffice. No. They must get just as nigh the water as they possibly can without falling in. And there they stand—miles of them—leagues. Inlanders all, they come from lanes and alleys, streets and avenues—north, east, south, and west. Yet here they all unite.</p>
<p>Once more. Say you are in the country; in some high land of lakes. Take almost any path you please, and ten to one it carries you down in a dale, and leaves you there by a pool in the stream. There is magic in it. Let the most absent-minded of men be plunged in his deepest reveries—stand that man on his legs, set his feet a-going, and he will infallibly lead you to water, if water there be in all that region.</p>";

/// Moby-Dick open in the reader.
pub fn reader(s: &mut App) {
    covers(s);
    let Some(row) = s.data.books.iter().find(|b| b.title == "Moby-Dick").cloned() else { return };
    let mut book = crate::book::Book { meta: Meta { title: row.title.clone(), author: row.author.clone(), ..Meta::default() }, ..Default::default() };
    book.chapters.push(crate::book::Chapter { title: "Loomings".into(), blocks: crate::book::html::blocks(LOOMINGS).blocks });
    book.toc.push(crate::book::TocEntry { title: "Chapter 1: Loomings".into(), chapter: 0, block: 0, depth: 0 });
    if let Some(lib) = &s.lib {
        let mut reader = crate::reader::Reader::new(lib, row, book, Place::default(), None);
        reader.look.layout = crate::reader::Layout::Pages;
        reader.retype();
        s.reader = Some(reader);
        s.screen = Screen::Reader;
    }
}

/// A book file of your own, open in the reader: `RIBBON_BOOK` names the file, `RIBBON_AT` a
/// contents entry to open at, and `RIBBON_LAYOUT=pages` the paged layout.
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
    let entry = parsed.toc.iter().find(|t| !at.is_empty() && t.title.contains(&at));
    let place = entry.map_or(Place::default(), |t| Place { chapter: t.chapter, block: t.block, offset: 0 });
    eprintln!("{}: {} chapters, {} contents entries, {} words, opens at {place:?}", row.title, parsed.chapters.len(), parsed.toc.len(), parsed.words());
    let mut reader = crate::reader::Reader::new(lib, row, parsed, place, None);
    if std::env::var("RIBBON_LAYOUT").is_ok_and(|l| l == "pages") {
        reader.look.layout = crate::reader::Layout::Pages;
        reader.retype();
    }
    s.reader = Some(reader);
    s.screen = Screen::Reader;
}

pub fn reader_scroll(s: &mut App) {
    reader(s);
    if let Some(r) = &mut s.reader {
        r.look.layout = crate::reader::Layout::Scroll;
        r.panel = Some(crate::reader::Panel::Contents);
        r.retype();
    }
}

pub fn reader_night(s: &mut App) {
    reader(s);
    if let Some(r) = &mut s.reader {
        r.look.paper = crate::reader::Paper::Night;
        r.appearance = true;
    }
}

pub fn states(s: &mut App) {
    *s = base();
    s.screen = Screen::Library;
    s.nav = Nav::Shelf("states".into());
}

fn stock(lib: &Library) {
    let db = &lib.db;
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
        let Ok(id) = db.add_book(&path, b.format, &meta, size, cover.as_deref(), added) else { continue };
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
}
