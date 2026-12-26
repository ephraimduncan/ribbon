pub struct Book {
    pub code: &'static str,
    pub name: &'static str,
    pub chapters: u16,
    /// A short name with a capital can also be a word or a unit, such as "is" or "pt". It counts only with its
    /// capital and a verse, as in "Is. 53:5".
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
    book("JDG", "Judges", 21, &["judg", "jdg", "jgs"]),
    book("RUT", "Ruth", 4, &["rut", "ru"]),
    book("1SA", "1 Samuel", 31, &["sam", "sa", "sm"]),
    book("2SA", "2 Samuel", 24, &["sam", "sa", "sm"]),
    book("1KI", "1 Kings", 22, &["kgs", "kin", "ki"]),
    book("2KI", "2 Kings", 25, &["kgs", "kin", "ki"]),
    book("1CH", "1 Chronicles", 29, &["chron", "chr", "ch"]),
    book("2CH", "2 Chronicles", 36, &["chron", "chr", "ch"]),
    book("EZR", "Ezra", 10, &["ezr"]),
    book("NEH", "Nehemiah", 13, &["neh"]),
    book("EST", "Esther", 10, &["esth", "est"]),
    book("JOB", "Job", 42, &["Jb"]),
    book("PSA", "Psalms", 150, &["psalm", "psa", "pss", "ps"]),
    book("PRO", "Proverbs", 31, &["prov", "pro", "prv"]),
    book("ECC", "Ecclesiastes", 12, &["eccles", "eccl", "ecc"]),
    book("SNG", "Song of Solomon", 8, &["song of songs", "song of sol", "song", "sos"]),
    book("ISA", "Isaiah", 66, &["isa", "Is"]),
    book("JER", "Jeremiah", 52, &["jer"]),
    book("LAM", "Lamentations", 5, &["lam"]),
    book("EZK", "Ezekiel", 48, &["ezek", "ezk"]),
    book("DAN", "Daniel", 12, &["dan", "dn"]),
    book("HOS", "Hosea", 14, &["hos"]),
    book("JOL", "Joel", 3, &["Jl"]),
    book("AMO", "Amos", 9, &["Am"]),
    book("OBA", "Obadiah", 1, &["obad", "oba"]),
    book("JON", "Jonah", 4, &["jon"]),
    book("MIC", "Micah", 7, &["mic", "Mi"]),
    book("NAM", "Nahum", 3, &["nah", "Na"]),
    book("HAB", "Habakkuk", 3, &["hab", "Hb"]),
    book("ZEP", "Zephaniah", 3, &["zeph", "zep"]),
    book("HAG", "Haggai", 2, &["hag", "Hg"]),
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
    book("1TI", "1 Timothy", 6, &["tim", "ti", "tm"]),
    book("2TI", "2 Timothy", 4, &["tim", "ti", "tm"]),
    book("TIT", "Titus", 3, &["tit"]),
    book("PHM", "Philemon", 1, &["philem", "phlm", "phm"]),
    book("HEB", "Hebrews", 13, &["heb"]),
    book("JAS", "James", 5, &["jas"]),
    book("1PE", "1 Peter", 5, &["pet", "pe", "Pt"]),
    book("2PE", "2 Peter", 3, &["pet", "pe", "Pt"]),
    book("1JN", "1 John", 5, &["jhn", "jn"]),
    book("2JN", "2 John", 1, &["jhn", "jn"]),
    book("3JN", "3 John", 1, &["jhn", "jn"]),
    book("JUD", "Jude", 1, &[]),
    book("REV", "Revelation", 22, &["revelations", "rev", "Rv"]),
];

/// The last verse of each chapter, as most versions number the verses.
const LAST_VERSES: [&[u16]; 66] = [
    &[31, 25, 24, 26, 32, 22, 24, 22, 29, 32, 32, 20, 18, 24, 21, 16, 27, 33, 38, 18, 34, 24, 20, 67, 34, 35, 46, 22, 35, 43, 55, 32, 20, 31, 29, 43, 36, 30, 23, 23, 57, 38, 34, 34, 28, 34, 31, 22, 33, 26],
    &[22, 25, 22, 31, 23, 30, 25, 32, 35, 29, 10, 51, 22, 31, 27, 36, 16, 27, 25, 26, 36, 31, 33, 18, 40, 37, 21, 43, 46, 38, 18, 35, 23, 35, 35, 38, 29, 31, 43, 38],
    &[17, 16, 17, 35, 19, 30, 38, 36, 24, 20, 47, 8, 59, 57, 33, 34, 16, 30, 37, 27, 24, 33, 44, 23, 55, 46, 34],
    &[54, 34, 51, 49, 31, 27, 89, 26, 23, 36, 35, 16, 33, 45, 41, 50, 13, 32, 22, 29, 35, 41, 30, 25, 18, 65, 23, 31, 40, 16, 54, 42, 56, 29, 34, 13],
    &[46, 37, 29, 49, 33, 25, 26, 20, 29, 22, 32, 32, 18, 29, 23, 22, 20, 22, 21, 20, 23, 30, 25, 22, 19, 19, 26, 68, 29, 20, 30, 52, 29, 12],
    &[18, 24, 17, 24, 15, 27, 26, 35, 27, 43, 23, 24, 33, 15, 63, 10, 18, 28, 51, 9, 45, 34, 16, 33],
    &[36, 23, 31, 24, 31, 40, 25, 35, 57, 18, 40, 15, 25, 20, 20, 31, 13, 31, 30, 48, 25],
    &[22, 23, 18, 22],
    &[28, 36, 21, 22, 12, 21, 17, 22, 27, 27, 15, 25, 23, 52, 35, 23, 58, 30, 24, 42, 15, 23, 29, 22, 44, 25, 12, 25, 11, 31, 13],
    &[27, 32, 39, 12, 25, 23, 29, 18, 13, 19, 27, 31, 39, 33, 37, 23, 29, 33, 43, 26, 22, 51, 39, 25],
    &[53, 46, 28, 34, 18, 38, 51, 66, 28, 29, 43, 33, 34, 31, 34, 34, 24, 46, 21, 43, 29, 53],
    &[18, 25, 27, 44, 27, 33, 20, 29, 37, 36, 21, 21, 25, 29, 38, 20, 41, 37, 37, 21, 26, 20, 37, 20, 30],
    &[54, 55, 24, 43, 26, 81, 40, 40, 44, 14, 47, 40, 14, 17, 29, 43, 27, 17, 19, 8, 30, 19, 32, 31, 31, 32, 34, 21, 30],
    &[17, 18, 17, 22, 14, 42, 22, 18, 31, 19, 23, 16, 22, 15, 19, 14, 19, 34, 11, 37, 20, 12, 21, 27, 28, 23, 9, 27, 36, 27, 21, 33, 25, 33, 27, 23],
    &[11, 70, 13, 24, 17, 22, 28, 36, 15, 44],
    &[11, 20, 32, 23, 19, 19, 73, 18, 38, 39, 36, 47, 31],
    &[22, 23, 15, 17, 14, 14, 10, 17, 32, 3],
    &[22, 13, 26, 21, 27, 30, 21, 22, 35, 22, 20, 25, 28, 22, 35, 22, 16, 21, 29, 29, 34, 30, 17, 25, 6, 14, 23, 28, 25, 31, 40, 22, 33, 37, 16, 33, 24, 41, 30, 24, 34, 17],
    &[6, 12, 8, 8, 12, 10, 17, 9, 20, 18, 7, 8, 6, 7, 5, 11, 15, 50, 14, 9, 13, 31, 6, 10, 22, 12, 14, 9, 11, 12, 24, 11, 22, 22, 28, 12, 40, 22, 13, 17, 13, 11, 5, 26, 17, 11, 9, 14, 20, 23, 19, 9, 6, 7, 23, 13, 11, 11, 17, 12, 8, 12, 11, 10, 13, 20, 7, 35, 36, 5, 24, 20, 28, 23, 10, 12, 20, 72, 13, 19, 16, 8, 18, 12, 13, 17, 7, 18, 52, 17, 16, 15, 5, 23, 11, 13, 12, 9, 9, 5, 8, 28, 22, 35, 45, 48, 43, 13, 31, 7, 10, 10, 9, 8, 18, 19, 2, 29, 176, 7, 8, 9, 4, 8, 5, 6, 5, 6, 8, 8, 3, 18, 3, 3, 21, 26, 9, 8, 24, 13, 10, 7, 12, 15, 21, 10, 20, 14, 9, 6],
    &[33, 22, 35, 27, 23, 35, 27, 36, 18, 32, 31, 28, 25, 35, 33, 33, 28, 24, 29, 30, 31, 29, 35, 34, 28, 28, 27, 28, 27, 33, 31],
    &[18, 26, 22, 16, 20, 12, 29, 17, 18, 20, 10, 14],
    &[17, 17, 11, 16, 16, 13, 13, 14],
    &[31, 22, 26, 6, 30, 13, 25, 22, 21, 34, 16, 6, 22, 32, 9, 14, 14, 7, 25, 6, 17, 25, 18, 23, 12, 21, 13, 29, 24, 33, 9, 20, 24, 17, 10, 22, 38, 22, 8, 31, 29, 25, 28, 28, 25, 13, 15, 22, 26, 11, 23, 15, 12, 17, 13, 12, 21, 14, 21, 22, 11, 12, 19, 12, 25, 24],
    &[19, 37, 25, 31, 31, 30, 34, 22, 26, 25, 23, 17, 27, 22, 21, 21, 27, 23, 15, 18, 14, 30, 40, 10, 38, 24, 22, 17, 32, 24, 40, 44, 26, 22, 19, 32, 21, 28, 18, 16, 18, 22, 13, 30, 5, 28, 7, 47, 39, 46, 64, 34],
    &[22, 22, 66, 22, 22],
    &[28, 10, 27, 17, 17, 14, 27, 18, 11, 22, 25, 28, 23, 23, 8, 63, 24, 32, 14, 49, 32, 31, 49, 27, 17, 21, 36, 26, 21, 26, 18, 32, 33, 31, 15, 38, 28, 23, 29, 49, 26, 20, 27, 31, 25, 24, 23, 35],
    &[21, 49, 30, 37, 31, 28, 28, 27, 27, 21, 45, 13],
    &[11, 23, 5, 19, 15, 11, 16, 14, 17, 15, 12, 14, 16, 9],
    &[20, 32, 21],
    &[15, 16, 15, 13, 27, 14, 17, 14, 15],
    &[21],
    &[17, 10, 10, 11],
    &[16, 13, 12, 13, 15, 16, 20],
    &[15, 13, 19],
    &[17, 20, 19],
    &[18, 15, 20],
    &[15, 23],
    &[21, 13, 10, 14, 11, 15, 14, 23, 17, 12, 17, 14, 9, 21],
    &[14, 17, 18, 6],
    &[25, 23, 17, 25, 48, 34, 29, 34, 38, 42, 30, 50, 58, 36, 39, 28, 27, 35, 30, 34, 46, 46, 39, 51, 46, 75, 66, 20],
    &[45, 28, 35, 41, 43, 56, 37, 38, 50, 52, 33, 44, 37, 72, 47, 20],
    &[80, 52, 38, 44, 39, 49, 50, 56, 62, 42, 54, 59, 35, 35, 32, 31, 37, 43, 48, 47, 38, 71, 56, 53],
    &[51, 25, 36, 54, 47, 71, 53, 59, 41, 42, 57, 50, 38, 31, 27, 33, 26, 40, 42, 31, 25],
    &[26, 47, 26, 37, 42, 15, 60, 40, 43, 48, 30, 25, 52, 28, 41, 40, 34, 28, 41, 38, 40, 30, 35, 27, 27, 32, 44, 31],
    &[32, 29, 31, 25, 21, 23, 25, 39, 33, 21, 36, 21, 14, 23, 33, 27],
    &[31, 16, 23, 21, 13, 20, 40, 13, 27, 33, 34, 31, 13, 40, 58, 24],
    &[24, 17, 18, 18, 21, 18, 16, 24, 15, 18, 33, 21, 14],
    &[24, 21, 29, 31, 26, 18],
    &[23, 22, 21, 32, 33, 24],
    &[30, 30, 21, 23],
    &[29, 23, 25, 18],
    &[10, 20, 13, 18, 28],
    &[12, 17, 18],
    &[20, 15, 16, 16, 25, 21],
    &[18, 26, 17, 22],
    &[16, 15, 15],
    &[25],
    &[14, 18, 19, 16, 14, 20, 28, 13, 28, 39, 40, 29, 25],
    &[27, 26, 18, 17, 20],
    &[25, 25, 22, 19, 14],
    &[21, 22, 18],
    &[10, 29, 24, 21, 21],
    &[13],
    &[14],
    &[25],
    &[20, 29, 22, 11, 14, 17, 17, 13, 21, 11, 19, 17, 18, 20, 8, 21, 18, 24, 21, 15, 27, 21],
];

/// The chapters that have more verses in some versions, each with its last verse there. Most of them are in the NABRE.
const LONGER: &[(&str, &[(u16, u16)])] = &[
    ("GEN", &[(32, 33)]),
    ("EXO", &[(7, 29), (21, 37)]),
    ("LEV", &[(5, 26)]),
    ("NUM", &[(17, 28), (25, 19), (30, 17)]),
    ("DEU", &[(13, 19), (23, 26), (28, 69)]),
    ("1SA", &[(21, 16), (24, 23)]),
    ("2SA", &[(19, 44)]),
    ("1KI", &[(5, 32), (22, 54)]),
    ("2KI", &[(12, 22)]),
    ("1CH", &[(5, 41), (12, 41)]),
    ("2CH", &[(1, 18), (13, 23)]),
    ("NEH", &[(3, 38), (10, 40)]),
    ("JOB", &[(40, 32)]),
    ("PSA", &[(3, 9), (4, 9), (5, 13), (6, 11), (7, 18), (8, 10), (9, 21), (12, 9), (18, 51), (19, 15), (20, 10), (21, 14), (22, 32), (30, 13), (31, 25), (34, 23), (36, 13), (38, 23), (39, 14), (40, 18), (41, 14), (42, 12), (44, 27), (45, 18), (46, 12), (47, 10), (48, 15), (49, 21), (51, 21), (52, 11), (53, 7), (54, 9), (55, 24), (56, 14), (57, 12), (58, 12), (59, 18), (60, 14), (61, 9), (62, 13), (63, 12), (64, 11), (65, 14), (67, 8), (68, 36), (69, 37), (70, 6), (75, 11), (76, 13), (77, 21), (80, 20), (81, 17), (83, 19), (84, 13), (85, 14), (88, 19), (89, 53), (92, 16), (102, 29), (108, 14), (140, 14), (142, 8)]),
    ("ECC", &[(4, 17)]),
    ("SNG", &[(7, 14)]),
    ("ISA", &[(8, 23)]),
    ("JER", &[(8, 23)]),
    ("EZK", &[(21, 37)]),
    ("DAN", &[(3, 100), (6, 29)]),
    ("HOS", &[(2, 25), (12, 15), (14, 10)]),
    ("JON", &[(2, 11)]),
    ("MIC", &[(4, 14)]),
    ("NAM", &[(2, 14)]),
    ("ZEC", &[(2, 17)]),
    ("ACT", &[(10, 49)]),
    ("ROM", &[(14, 26)]),
    ("3JN", &[(1, 15)]),
    ("REV", &[(12, 18)]),
];

pub fn last_verse(book: usize, chapter: u16) -> u16 {
    LAST_VERSES[book][usize::from(chapter) - 1]
}

pub fn has_verse(book: usize, chapter: u16, verse: u16) -> bool {
    let longer = LONGER.iter().find(|(code, _)| *code == BOOKS[book].code).and_then(|(_, chapters)| chapters.iter().find(|(longer, _)| *longer == chapter));
    (1..=longer.map_or(last_verse(book, chapter), |&(_, last)| last)).contains(&verse)
}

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

    pub fn chapter_label(&self) -> String {
        let book = &BOOKS[self.book];
        format!("{} {}", if book.code == "PSA" { "Psalm" } else { book.name }, self.chapter)
    }

    /// The first and the last verse of each unbroken part of the verses.
    pub fn runs(&self) -> Vec<(u16, u16)> {
        let mut runs: Vec<(u16, u16)> = Vec::new();
        for &verse in &self.verses {
            match runs.last_mut() {
                Some(run) if verse == run.1 + 1 => run.1 = verse,
                _ => runs.push((verse, verse)),
            }
        }
        runs
    }

    pub fn label(&self) -> String {
        let runs = self.runs();
        if runs.is_empty() {
            return self.chapter_label();
        }
        let verses: Vec<String> = runs.iter().map(|&(from, to)| if from == to { from.to_string() } else { format!("{from}–{to}") }).collect();
        format!("{}:{}", self.chapter_label(), verses.join(", "))
    }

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