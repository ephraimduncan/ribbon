//! The books of the Bible, and a place in them.

pub struct Book {
    /// The name of the book in the files of the versions.
    pub code: &'static str,
    pub name: &'static str,
    pub chapters: u16,
    /// The short names that people write, in lower case.
    pub short: &'static [&'static str],
}

const fn book(code: &'static str, name: &'static str, chapters: u16, short: &'static [&'static str]) -> Book {
    Book { code, name, chapters, short }
}

pub const NEW_TESTAMENT: usize = 39;

pub const BOOKS: [Book; 66] = [
    book("GEN", "Genesis", 50, &["gen", "ge", "gn"]),
    book("EXO", "Exodus", 40, &["exod", "exo", "ex"]),
    book("LEV", "Leviticus", 27, &["lev", "lv"]),
    book("NUM", "Numbers", 36, &["num", "nm", "nu"]),
    book("DEU", "Deuteronomy", 34, &["deut", "deu", "dt"]),
    book("JOS", "Joshua", 24, &["josh", "jos"]),
    book("JDG", "Judges", 21, &["judg", "jdg"]),
    book("RUT", "Ruth", 4, &["rut", "ru"]),
    book("1SA", "1 Samuel", 31, &["sam", "sa"]),
    book("2SA", "2 Samuel", 24, &["sam", "sa"]),
    book("1KI", "1 Kings", 22, &["kgs", "kin", "ki"]),
    book("2KI", "2 Kings", 25, &["kgs", "kin", "ki"]),
    book("1CH", "1 Chronicles", 29, &["chron", "chr", "ch"]),
    book("2CH", "2 Chronicles", 36, &["chron", "chr", "ch"]),
    book("EZR", "Ezra", 10, &["ezr"]),
    book("NEH", "Nehemiah", 13, &["neh"]),
    book("EST", "Esther", 10, &["esth", "est"]),
    book("JOB", "Job", 42, &[]),
    book("PSA", "Psalms", 150, &["psalm", "psa", "pss", "ps"]),
    book("PRO", "Proverbs", 31, &["prov", "pro", "prv"]),
    book("ECC", "Ecclesiastes", 12, &["eccles", "eccl", "ecc"]),
    book("SNG", "Song of Solomon", 8, &["song of songs", "song", "sos"]),
    book("ISA", "Isaiah", 66, &["isa"]),
    book("JER", "Jeremiah", 52, &["jer"]),
    book("LAM", "Lamentations", 5, &["lam"]),
    book("EZK", "Ezekiel", 48, &["ezek", "ezk"]),
    book("DAN", "Daniel", 12, &["dan"]),
    book("HOS", "Hosea", 14, &["hos"]),
    book("JOL", "Joel", 3, &[]),
    book("AMO", "Amos", 9, &[]),
    book("OBA", "Obadiah", 1, &["obad", "oba"]),
    book("JON", "Jonah", 4, &["jon"]),
    book("MIC", "Micah", 7, &["mic"]),
    book("NAM", "Nahum", 3, &["nah"]),
    book("HAB", "Habakkuk", 3, &["hab"]),
    book("ZEP", "Zephaniah", 3, &["zeph", "zep"]),
    book("HAG", "Haggai", 2, &["hag"]),
    book("ZEC", "Zechariah", 14, &["zech", "zec"]),
    book("MAL", "Malachi", 4, &["mal"]),
    book("MAT", "Matthew", 28, &["matt", "mat", "mt"]),
    book("MRK", "Mark", 16, &["mrk", "mk"]),
    book("LUK", "Luke", 24, &["luk", "lk"]),
    book("JHN", "John", 21, &["jhn", "jn"]),
    book("ACT", "Acts", 28, &["act"]),
    book("ROM", "Romans", 16, &["rom"]),
    book("1CO", "1 Corinthians", 16, &["cor"]),
    book("2CO", "2 Corinthians", 13, &["cor"]),
    book("GAL", "Galatians", 6, &["gal"]),
    book("EPH", "Ephesians", 6, &["eph"]),
    book("PHP", "Philippians", 4, &["phil", "php"]),
    book("COL", "Colossians", 4, &["col"]),
    book("1TH", "1 Thessalonians", 5, &["thess", "thes", "th"]),
    book("2TH", "2 Thessalonians", 3, &["thess", "thes", "th"]),
    book("1TI", "1 Timothy", 6, &["tim", "ti"]),
    book("2TI", "2 Timothy", 4, &["tim", "ti"]),
    book("TIT", "Titus", 3, &["tit"]),
    book("PHM", "Philemon", 1, &["philem", "phm"]),
    book("HEB", "Hebrews", 13, &["heb"]),
    book("JAS", "James", 5, &["jas"]),
    book("1PE", "1 Peter", 5, &["pet", "pe"]),
    book("2PE", "2 Peter", 3, &["pet", "pe"]),
    book("1JN", "1 John", 5, &["jhn", "jn"]),
    book("2JN", "2 John", 1, &["jhn", "jn"]),
    book("3JN", "3 John", 1, &["jhn", "jn"]),
    book("JUD", "Jude", 1, &[]),
    book("REV", "Revelation", 22, &["revelations", "rev"]),
];

/// A chapter of a book, and the verses in it that a reference names. Chapters and verses
/// count from 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Passage {
    pub book: usize,
    pub chapter: u16,
    pub verses: Vec<u16>,
}

impl Passage {
    pub fn chapter(book: usize, chapter: u16) -> Passage {
        Passage { book, chapter, verses: Vec::new() }
    }

    /// "John 14", or "Psalm 23" for one of the Psalms.
    pub fn chapter_label(&self) -> String {
        let book = &BOOKS[self.book];
        format!("{} {}", if book.code == "PSA" { "Psalm" } else { book.name }, self.chapter)
    }

    /// "John 14:12", "Ezekiel 28:12–13", "1 Kings 1:5, 7".
    pub fn label(&self) -> String {
        let mut runs: Vec<(u16, u16)> = Vec::new();
        for &verse in &self.verses {
            match runs.last_mut() {
                Some(run) if verse == run.1 + 1 => run.1 = verse,
                _ => runs.push((verse, verse)),
            }
        }
        if runs.is_empty() {
            return self.chapter_label();
        }
        let verses: Vec<String> = runs.iter().map(|&(from, to)| if from == to { from.to_string() } else { format!("{from}–{to}") }).collect();
        format!("{}:{}", self.chapter_label(), verses.join(", "))
    }

    /// The chapter after this one or before it, into the next book at the end of a book.
    pub fn beside(&self, forward: bool) -> Option<Passage> {
        let chapters = BOOKS[self.book].chapters;
        match (forward, self.chapter) {
            (true, chapter) if chapter < chapters => Some(Passage::chapter(self.book, chapter + 1)),
            (true, _) => (self.book + 1 < BOOKS.len()).then(|| Passage::chapter(self.book + 1, 1)),
            (false, chapter) if chapter > 1 => Some(Passage::chapter(self.book, chapter - 1)),
            (false, _) => self.book.checked_sub(1).map(|book| Passage::chapter(book, BOOKS[book].chapters)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_testament_starts_at_matthew() {
        assert_eq!(BOOKS[NEW_TESTAMENT].code, "MAT");
    }

    #[test]
    fn a_step_past_the_end_of_a_book_goes_to_the_next_book() {
        let malachi = BOOKS.iter().position(|book| book.code == "MAL").unwrap();
        assert_eq!(Passage::chapter(malachi, 4).beside(true), Some(Passage::chapter(malachi + 1, 1)));
        assert_eq!(Passage::chapter(malachi + 1, 1).beside(false), Some(Passage::chapter(malachi, 4)));
        assert_eq!(Passage::chapter(0, 1).beside(false), None);
        assert_eq!(Passage::chapter(65, 22).beside(true), None);
    }
}