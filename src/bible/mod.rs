//! The Bible beside the book: the versions, where it is open, and the verses that are marked.

pub mod books;
pub mod reference;
pub mod view;

use crate::library::db::{Db, Pen, Stroke, Tint};
use books::{BOOKS, Passage};
use rune::TextSelection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;

pub struct Version {
    pub id: &'static str,
    pub short: &'static str,
    pub title: &'static str,
    /// The text as gzip of JSON: `books`, by the code of a book, holds its chapters, and a
    /// chapter holds the text of each verse.
    file: &'static [u8],
}

macro_rules! versions {
    ($(($id:literal, $short:literal, $title:literal)),* $(,)?) => {
        /// The versions that come with Ribbon, in the order of the menu.
        pub const VERSIONS: &[Version] = &[$(Version { id: $id, short: $short, title: $title, file: include_bytes!(concat!("../../assets/bibles/", $id, ".json.gz")) }),*];
    };
}

versions![
    ("eng-kjv2006", "KJV", "King James Version"),
    ("niv", "NIV", "New International Version (1984)"),
    ("nkjv", "NKJV", "New King James Version"),
    ("esv", "ESV", "English Standard Version"),
    ("nlt", "NLT", "New Living Translation"),
    ("gnt", "GNT", "Good News Translation"),
    ("ampc", "AMPC", "Amplified Bible, Classic Edition"),
    ("amp", "AMP", "Amplified Bible"),
    ("msg", "MSG", "The Message"),
    ("nasb", "NASB", "New American Standard Bible (1995)"),
    ("csb", "CSB", "Christian Standard Bible"),
    ("tpt", "TPT", "The Passion Translation (New Testament)"),
    ("nrsv", "NRSV", "New Revised Standard Version"),
    ("rsv", "RSV", "Revised Standard Version"),
    ("engbsb", "BSB", "Berean Standard Bible"),
    ("cev", "CEV", "Contemporary English Version"),
    ("gw", "GW", "God's Word Translation"),
    ("hcsb", "HCSB", "Holman Christian Standard Bible"),
    ("lsb", "LSB", "Legacy Standard Bible"),
    ("mev", "MEV", "Modern English Version"),
    ("net", "NET", "New English Translation"),
    ("nirv", "NIrV", "New International Reader's Version"),
    ("erv", "ERV", "Easy-to-Read Version"),
    ("easy", "EASY", "EasyEnglish Bible"),
    ("tlb", "TLB", "The Living Bible"),
    ("nabre", "NABRE", "New American Bible, Revised Edition"),
    ("asv", "ASV", "American Standard Version"),
    ("darby", "Darby", "Darby Translation"),
    ("ylt", "YLT", "Young's Literal Translation"),
    ("tyndale", "Tyndale", "Tyndale Bible (1537)"),
    ("web", "WEB", "World English Bible"),
];

/// The text of a version: for each of the 66 books, its chapters, and for each chapter the
/// text of its verses. A version that has no such book has no chapters for it.
type Text = Vec<Vec<Vec<String>>>;

impl Version {
    fn text(&self) -> Text {
        #[derive(Deserialize)]
        struct File {
            books: HashMap<String, Vec<Vec<String>>>,
        }
        let mut json = Vec::new();
        flate2::read::GzDecoder::new(self.file).read_to_end(&mut json).expect("a version is a gzip file");
        let mut file: File = serde_json::from_slice(&json).expect("a version is JSON");
        BOOKS.iter().map(|book| file.books.remove(book.code).unwrap_or_default()).collect()
    }
}

/// The width of the Bible until the reader drags its edge, and the least it can have.
pub const WIDTH: f32 = 480.0;
pub const NARROWEST: f32 = 400.0;

/// The three lists of the panel that goes to another place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tab {
    Book,
    Chapter,
    Verse,
}

/// The verses that the reader has just selected, and their words.
#[derive(Clone, Debug, PartialEq)]
pub struct Picked {
    pub first: u16,
    pub last: u16,
    pub text: String,
}

impl Picked {
    /// Reads a selection off the Bible. Each verse on screen has its first number in its key.
    pub fn of(selection: &TextSelection) -> Option<Picked> {
        let mut verses = selection.texts().iter().filter(|text| text.is_selected()).filter_map(|text| text.path().split('/').find_map(|key| key.strip_prefix("verse-")?.parse().ok()));
        let first: u16 = verses.next()?;
        Some(Picked { first, last: verses.next_back().unwrap_or(first), text: selection.text().to_string() })
    }
}

/// Verses that a version gives as one text. The Message joins verses, and leaves the text of
/// the later ones empty.
pub struct Run<'a> {
    pub first: u16,
    pub last: u16,
    pub text: &'a str,
}

impl Run<'_> {
    pub fn holds(&self, verse: u16) -> bool {
        (self.first..=self.last).contains(&verse)
    }
}

/// What the library keeps of the Bible between sittings.
#[derive(Serialize, Deserialize)]
struct Kept {
    on: bool,
    version: String,
    book: String,
    chapter: u16,
    width: f32,
}

pub struct Bible {
    /// The reader offers the Bible. It is off until the Aa panel turns it on.
    pub on: bool,
    pub open: bool,
    /// The version on screen, as its place in `VERSIONS`.
    pub version: usize,
    pub place: Passage,
    pub width: f32,
    /// The open list of the panel that goes to another place.
    pub index: Option<Tab>,
    /// The book whose chapters the Chapter list shows.
    pub browsed: usize,
    pub picked: Option<Picked>,
    /// The verses the reader has marked, by book, chapter and verse. A mark is on a whole
    /// verse, so that it stays in place when the version changes.
    pub marks: BTreeMap<(usize, u16, u16), Pen>,
    /// The text of the version on screen. It is read when the Bible first opens.
    text: Option<Text>,
}

impl Bible {
    pub fn new(db: &Db) -> Bible {
        let kept: Option<Kept> = db.setting("bible").and_then(|json| serde_json::from_str(&json).ok());
        let book = |code: &str| BOOKS.iter().position(|book| book.code == code);
        let place = kept.as_ref().and_then(|kept| {
            let book = book(&kept.book)?;
            Some(Passage::chapter(book, kept.chapter.clamp(1, BOOKS[book].chapters)))
        });
        // One setting holds the marks, so that the backup of the library takes them with the other settings.
        let marks: Vec<(String, u16, u16, usize, usize)> = db.setting("verse-marks").and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
        Bible {
            on: kept.as_ref().is_some_and(|kept| kept.on),
            open: false,
            version: kept.as_ref().and_then(|kept| VERSIONS.iter().position(|version| version.id == kept.version)).unwrap_or(0),
            place: place.unwrap_or(Passage::chapter(0, 1)),
            width: kept.map_or(WIDTH, |kept| kept.width),
            index: None,
            browsed: 0,
            picked: None,
            marks: marks.into_iter().filter_map(|(code, chapter, verse, tint, stroke)| Some(((book(&code)?, chapter, verse), (*Tint::ALL.get(tint)?, *Stroke::ALL.get(stroke)?)))).collect(),
            text: None,
        }
    }

    pub fn save(&self, db: &Db) {
        let kept = Kept { on: self.on, version: VERSIONS[self.version].id.into(), book: BOOKS[self.place.book].code.into(), chapter: self.place.chapter, width: self.width };
        if let Ok(json) = serde_json::to_string(&kept) {
            let _ = db.set_setting("bible", &json);
        }
    }

    fn save_marks(&self, db: &Db) {
        let marks: Vec<(&str, u16, u16, usize, usize)> = self.marks.iter().map(|(&(book, chapter, verse), &(tint, stroke))| (BOOKS[book].code, chapter, verse, tint as usize, stroke as usize)).collect();
        if let Ok(json) = serde_json::to_string(&marks) {
            let _ = db.set_setting("verse-marks", &json);
        }
    }

    /// Opens the Bible at a passage.
    pub fn go(&mut self, db: &Db, passage: Passage) {
        self.text.get_or_insert_with(|| VERSIONS[self.version].text());
        self.browsed = passage.book;
        self.place = passage;
        self.open = true;
        self.picked = None;
        self.save(db);
    }

    pub fn close(&mut self) {
        (self.open, self.index, self.picked) = (false, None, None);
    }

    pub fn set_version(&mut self, db: &Db, version: usize) {
        self.version = version;
        self.text = Some(VERSIONS[version].text());
        self.picked = None;
        self.save(db);
    }

    /// The chapter on screen in the version on screen.
    pub fn runs(&self) -> Vec<Run<'_>> {
        let chapter = self.text.as_ref().and_then(|text| text[self.place.book].get(usize::from(self.place.chapter) - 1));
        let mut runs: Vec<Run> = Vec::new();
        for (verse, text) in (1..).zip(chapter.into_iter().flatten()) {
            if !text.is_empty() {
                runs.push(Run { first: verse, last: verse, text });
            } else if let Some(run) = runs.last_mut() {
                run.last = verse;
            }
        }
        runs
    }

    /// The pen of the mark on a verse.
    pub fn mark_on(&self, verse: u16) -> Option<Pen> {
        self.marks.get(&(self.place.book, self.place.chapter, verse)).copied()
    }

    /// The first numbers of the selected verses, as the marks know them.
    fn picked_verses(&self) -> Vec<u16> {
        let Some(picked) = &self.picked else { return Vec::new() };
        self.runs().iter().map(|run| run.first).filter(|first| (picked.first..=picked.last).contains(first)).collect()
    }

    pub fn picked_a_mark(&self) -> bool {
        self.picked_verses().into_iter().any(|verse| self.mark_on(verse).is_some())
    }

    /// Marks the selected verses, or takes their marks off when there is no pen.
    pub fn mark(&mut self, db: &Db, pen: Option<Pen>) {
        for verse in self.picked_verses() {
            let key = (self.place.book, self.place.chapter, verse);
            if let Some(pen) = pen {
                self.marks.insert(key, pen);
            } else {
                self.marks.remove(&key);
            }
        }
        self.picked = None;
        self.save_marks(db);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_version_has_its_text() {
        let john = BOOKS.iter().position(|book| book.code == "JHN").unwrap();
        for version in VERSIONS {
            let text = version.text();
            assert_eq!(text.len(), 66, "{}", version.id);
            assert_eq!(text[john].len(), 21, "{}", version.id);
            assert!(!text[john][2][15].is_empty(), "{} has no John 3:16", version.id);
        }
    }

    #[test]
    fn joined_verses_are_one_run() {
        let db = Db::open(std::path::Path::new(":memory:")).unwrap();
        let mut bible = Bible::new(&db);
        let message = VERSIONS.iter().position(|version| version.id == "msg").unwrap();
        bible.set_version(&db, message);
        bible.go(&db, reference::find("John 14:12").unwrap());
        let run = bible.runs().into_iter().find(|run| run.holds(12)).unwrap();
        assert_eq!((run.first, run.last), (11, 14));
    }

    #[test]
    fn marks_and_the_place_come_back_from_the_library() {
        let db = Db::open(std::path::Path::new(":memory:")).unwrap();
        let mut bible = Bible::new(&db);
        assert!(!bible.on);
        bible.on = true;
        bible.go(&db, reference::find("Luke 22:19").unwrap());
        bible.picked = Some(Picked { first: 19, last: 20, text: String::new() });
        bible.mark(&db, Some((Tint::Blue, Stroke::Underline)));
        bible.picked = Some(Picked { first: 20, last: 20, text: String::new() });
        bible.mark(&db, None);

        let again = Bible::new(&db);
        assert!(again.on && !again.open);
        assert_eq!(again.place, Passage::chapter(bible.place.book, 22));
        assert_eq!(again.marks.into_iter().collect::<Vec<_>>(), [((bible.place.book, 22, 19), (Tint::Blue, Stroke::Underline))]);
    }
}