pub mod books;
pub mod reference;
pub mod view;

use crate::library::db::{Db, Pen, Stroke, Tint};
use books::{BOOKS, Passage};
use rune::TextSelection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::ops::RangeInclusive;

pub struct Version {
    pub id: &'static str,
    pub short: &'static str,
    pub title: &'static str,
    file: &'static [u8],
}

macro_rules! versions {
    ($(($id:literal, $short:literal, $title:literal)),* $(,)?) => {
        pub static VERSIONS: &[Version] = &[$(Version { id: $id, short: $short, title: $title, file: include_bytes!(concat!("../../assets/bibles/", $id, ".json.gz")) }),*];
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

pub const WIDTH: f32 = 480.0;
pub const NARROWEST: f32 = 400.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tab {
    Book,
    Chapter,
    Verse,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Picked {
    pub first: u16,
    pub last: u16,
    pub text: String,
}

impl Picked {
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

#[derive(Serialize, Deserialize)]
struct Kept {
    on: bool,
    version: String,
    book: String,
    chapter: u16,
    width: f32,
}

pub struct Bible {
    pub on: bool,
    pub open: bool,
    pub version: usize,
    pub place: Passage,
    pub width: f32,
    pub index: Option<Tab>,
    pub browsed: usize,
    pub picked: Option<Picked>,
    pub marks: BTreeMap<(usize, u16, u16), Pen>,
    /// Each verse of the open chapter that the books of the library quote, with the number of books.
    pub quoted: Vec<(u16, usize)>,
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
            quoted: Vec::new(),
            text: None,
        }
    }

    pub fn save(&self, db: &Db) {
        let kept = Kept { on: self.on, version: VERSIONS[self.version].id.into(), book: BOOKS[self.place.book].code.into(), chapter: self.place.chapter, width: self.width };
        if let Ok(json) = serde_json::to_string(&kept) {
            let _ = db.set_setting("bible", &json);
        }
    }

    fn save_marks(&self, db: &Db) -> rusqlite::Result<()> {
        let marks: Vec<(&str, u16, u16, usize, usize)> = self.marks.iter().map(|(&(book, chapter, verse), &(tint, stroke))| (BOOKS[book].code, chapter, verse, tint as usize, stroke as usize)).collect();
        db.set_setting("verse-marks", &serde_json::to_string(&marks).expect("marks are JSON"))
    }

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

    /// A chapter that a version does not have gives no runs. When only its first verses are missing, their run has no text.
    pub fn runs(&self) -> Vec<Run<'_>> {
        let chapter = self.text.as_ref().and_then(|text| text[self.place.book].get(usize::from(self.place.chapter) - 1));
        let mut runs: Vec<Run> = Vec::new();
        for (verse, text) in (1..).zip(chapter.into_iter().flatten()) {
            match runs.last_mut() {
                Some(run) if text.is_empty() => run.last = verse,
                _ => runs.push(Run { first: verse, last: verse, text }),
            }
        }
        if runs.iter().all(|run| run.text.is_empty()) {
            runs.clear();
        }
        runs
    }

    pub fn mark_on(&self, mut verses: RangeInclusive<u16>) -> Option<Pen> {
        verses.find_map(|verse| self.marks.get(&(self.place.book, self.place.chapter, verse)).copied())
    }

    fn picked_verses(&self) -> Vec<u16> {
        let Some(picked) = &self.picked else { return Vec::new() };
        self.runs().iter().filter(|run| (picked.first..=picked.last).contains(&run.first)).flat_map(|run| run.first..=run.last).collect()
    }

    /// The selected words, then a line with their reference, such as "John 14:12–14 KJV".
    pub fn quotation(&self) -> Option<String> {
        let picked = self.picked.as_ref()?;
        let passage = Passage { verses: self.picked_verses(), ..self.place.clone() };
        Some(format!("{}\n{} {}", picked.text.trim_end(), passage.label(), VERSIONS[self.version].short))
    }

    pub fn picked_a_mark(&self) -> bool {
        self.picked_verses().into_iter().any(|verse| self.mark_on(verse..=verse).is_some())
    }

    pub fn mark(&mut self, db: &Db, pen: Option<Pen>) -> rusqlite::Result<()> {
        let before = self.marks.clone();
        for verse in self.picked_verses() {
            let key = (self.place.book, self.place.chapter, verse);
            if let Some(pen) = pen {
                self.marks.insert(key, pen);
            } else {
                self.marks.remove(&key);
            }
        }
        self.picked = None;
        self.save_marks(db).inspect_err(|_| self.marks = before)
    }

    pub fn set_marks(&mut self, db: &Db, marks: BTreeMap<(usize, u16, u16), Pen>) -> rusqlite::Result<()> {
        let before = std::mem::replace(&mut self.marks, marks);
        self.save_marks(db).inspect_err(|_| self.marks = before)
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

        bible.picked = Some(Picked { first: 11, last: 15, text: "Believe me.\n".into() });
        assert_eq!(bible.quotation().unwrap(), "Believe me.\nJohn 14:11–17 MSG");
        bible.picked = Some(Picked { first: 11, last: 11, text: "Believe me".into() });
        assert_eq!(bible.quotation().unwrap(), "Believe me\nJohn 14:11–14 MSG");
    }

    fn open(db: &Db, version: &str, place: &str) -> Bible {
        let mut bible = Bible::new(db);
        bible.set_version(db, VERSIONS.iter().position(|v| v.id == version).unwrap());
        bible.go(db, reference::find(place).unwrap());
        bible
    }

    #[test]
    fn a_missing_first_verse_keeps_its_place() {
        let db = Db::open(std::path::Path::new(":memory:")).unwrap();
        let runs = |version, place| open(&db, version, place).runs().iter().map(|run| (run.first, run.last, run.text.is_empty())).collect::<Vec<_>>();
        assert_eq!(runs("gnt", "1 Samuel 13")[..2], [(1, 1, true), (2, 2, false)]);
        assert!(runs("tpt", "Ezekiel 28").is_empty());
        assert!(runs("nabre", "Joel 3").is_empty());
    }

    #[test]
    fn a_mark_on_joined_verses_is_on_each_of_them() {
        let db = Db::open(std::path::Path::new(":memory:")).unwrap();
        let pen = (Tint::Blue, Stroke::Marker);
        let pick = |first| Some(Picked { first, last: first, text: String::new() });
        let mut message = open(&db, "msg", "John 14");
        message.picked = pick(11);
        message.mark(&db, Some(pen)).unwrap();
        assert_eq!(message.marks.keys().map(|key| key.2).collect::<Vec<_>>(), [11, 12, 13, 14]);

        let mut king_james = open(&db, "eng-kjv2006", "John 14");
        for verse in [11, 13, 14] {
            king_james.picked = pick(verse);
            king_james.mark(&db, None).unwrap();
        }
        let mut message = open(&db, "msg", "John 14");
        assert_eq!(message.mark_on(11..=14), Some(pen));
        message.picked = pick(11);
        assert!(message.picked_a_mark());
        message.mark(&db, None).unwrap();
        assert!(message.marks.is_empty());
    }

    #[test]
    fn a_mark_that_is_not_saved_does_not_show() {
        let file = std::env::temp_dir().join(format!("ribbon-marks-{}.db", std::process::id()));
        let db = Db::open(&file).unwrap();
        let mut bible = open(&db, "eng-kjv2006", "John 14");
        rusqlite::Connection::open(&file).unwrap().execute_batch("DROP TABLE settings").unwrap();
        bible.picked = Some(Picked { first: 1, last: 1, text: String::new() });
        assert!(bible.mark(&db, Some((Tint::Blue, Stroke::Marker))).is_err());
        assert!(bible.marks.is_empty());
        drop(db);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn marks_and_the_place_come_back_from_the_library() {
        let db = Db::open(std::path::Path::new(":memory:")).unwrap();
        let mut bible = Bible::new(&db);
        assert!(!bible.on);
        bible.on = true;
        bible.go(&db, reference::find("Luke 22:19").unwrap());
        bible.picked = Some(Picked { first: 19, last: 20, text: String::new() });
        bible.mark(&db, Some((Tint::Blue, Stroke::Underline))).unwrap();
        bible.picked = Some(Picked { first: 20, last: 20, text: String::new() });
        bible.mark(&db, None).unwrap();

        let again = Bible::new(&db);
        assert!(again.on && !again.open);
        assert_eq!(again.place, Passage::chapter(bible.place.book, 22));
        assert_eq!(again.marks.into_iter().collect::<Vec<_>>(), [((bible.place.book, 22, 19), (Tint::Blue, Stroke::Underline))]);
    }
}