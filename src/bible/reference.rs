//! Finds a Bible reference in text that the reader selected.

use super::books::{BOOKS, Book, Passage};

/// The first reference in the text: "Luke 10:10", "Luke 10 10", "Luke 22:28, 29",
/// "1 Cor. 13:4-7", "Luke 22 v 19", or a chapter alone, as "Ps 23".
pub fn find(text: &str) -> Option<Passage> {
    let mut before = ' ';
    for (at, c) in text.char_indices() {
        if !before.is_alphanumeric()
            && c.is_alphanumeric()
            && let Some(passage) = BOOKS.iter().enumerate().find_map(|(book, named)| passage(Scan(&text[at..]), book, named))
        {
            return Some(passage);
        }
        before = c;
    }
    None
}

/// The reference at the start of the text, if it starts with the name of this book.
fn passage(mut scan: Scan, book: usize, named: &Book) -> Option<Passage> {
    scan.name(named)?;
    scan.eat(&["."]);
    scan.spaces();
    let first = scan.number()?;
    let verse = scan.attempt(|scan| {
        scan.before_a_verse().then_some(())?;
        scan.number()
    });
    // "Jude 3" names a verse, because the book has one chapter.
    if named.chapters == 1 && verse.is_none() {
        return Some(Passage { book, chapter: 1, verses: vec![first] });
    }
    if first < 1 || first > named.chapters {
        return None;
    }
    let Some(verse) = verse else { return Some(Passage::chapter(book, first)) };
    let last = scan.attempt(|scan| {
        scan.spaces();
        scan.eat(&["-", "–", "—"]).then_some(())?;
        scan.spaces();
        scan.number()
    });
    let mut verses: Vec<u16> = (verse..=last.unwrap_or(verse).max(verse)).collect();
    // "28, 29" are two verses. The "4" of "3:16, 4:2" starts a reference of its own.
    while let Some(more) = scan.attempt(|scan| {
        scan.spaces();
        scan.eat(&[","]).then_some(())?;
        scan.spaces();
        let more = scan.number()?;
        let mut after = Scan(scan.0);
        after.spaces();
        (!(after.eat(&[":", "."]) && after.spaces_then_digit())).then_some(more)
    }) {
        verses.push(more);
    }
    Some(Passage { book, chapter: first, verses })
}

/// What is left of the text to read.
#[derive(Clone, Copy)]
struct Scan<'a>(&'a str);

impl Scan<'_> {
    /// Reads with `f`, and goes back to where it was when `f` finds nothing.
    fn attempt<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let from = *self;
        let found = f(self);
        if found.is_none() {
            *self = from;
        }
        found
    }

    /// Takes the first of the words that the text starts with, in any case.
    fn eat(&mut self, words: &[&str]) -> bool {
        let Some(word) = words.iter().find(|word| self.0.get(..word.len()).is_some_and(|start| start.eq_ignore_ascii_case(word))) else { return false };
        self.0 = &self.0[word.len()..];
        true
    }

    fn spaces(&mut self) -> bool {
        let rest = self.0.trim_start();
        let any = rest.len() < self.0.len();
        self.0 = rest;
        any
    }

    fn spaces_then_digit(mut self) -> bool {
        self.spaces();
        self.0.starts_with(|c: char| c.is_ascii_digit())
    }

    /// A number of one to three figures.
    fn number(&mut self) -> Option<u16> {
        let figures = self.0.find(|c: char| !c.is_ascii_digit()).unwrap_or(self.0.len());
        if !(1..=3).contains(&figures) {
            return None;
        }
        let number = self.0[..figures].parse().ok()?;
        self.0 = &self.0[figures..];
        Some(number)
    }

    /// The name of a book, as "2 Samuel", "II Sam", "2nd Samuel" or "Second Samuel" for the
    /// second book of Samuel. The name ends where its letters end: "John" is not in "Johnson".
    fn name(&mut self, book: &Book) -> Option<()> {
        let name = match book.name.split_once(' ') {
            Some((number, name)) if number.len() == 1 => {
                let written: &[&str] = match number {
                    "1" => &["first", "1st", "1", "i"],
                    "2" => &["second", "2nd", "2", "ii"],
                    _ => &["third", "3rd", "3", "iii"],
                };
                self.eat(written).then_some(())?;
                self.spaces();
                name
            }
            _ => book.name,
        };
        std::iter::once(&name).chain(book.short).find_map(|name| {
            self.attempt(|scan| {
                scan.eat(&[*name]).then_some(())?;
                (!scan.0.starts_with(char::is_alphabetic)).then_some(())
            })
        })
    }

    /// What stands between a chapter and a verse: a colon or a full stop, "v" or "verse", or
    /// only a space.
    fn before_a_verse(&mut self) -> bool {
        let spaced = self.spaces();
        if self.eat(&[":", "."]) {
            self.spaces();
            return true;
        }
        if spaced && self.eat(&["verses", "verse", "vv", "vs", "v"]) {
            self.eat(&["."]);
            self.spaces();
        }
        spaced
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> String {
        find(text).map_or("none".into(), |passage| passage.label())
    }

    #[test]
    fn a_chapter_and_a_verse_are_found_however_they_are_joined() {
        assert_eq!(found("Luke 10:10"), "Luke 10:10");
        assert_eq!(found("Luke 5 5"), "Luke 5:5");
        assert_eq!(found("Jn 3.16"), "John 3:16");
        assert_eq!(found("Luke 22 v 19"), "Luke 22:19");
        assert_eq!(found("Luke 22 verse 19"), "Luke 22:19");
        assert_eq!(found("Psalm 119:105"), "Psalm 119:105");
    }

    #[test]
    fn more_than_one_verse_is_a_range_or_a_list() {
        assert_eq!(found("Ezekiel 28:12, 13"), "Ezekiel 28:12–13");
        assert_eq!(found("1 Cor. 13:4-7"), "1 Corinthians 13:4–7");
        assert_eq!(found("I Kings 1:5, 7"), "1 Kings 1:5, 7");
        assert_eq!(found("Matt 26:47, 48"), "Matthew 26:47–48");
        assert_eq!(found("see John 3:16, 4:2 too"), "John 3:16");
    }

    #[test]
    fn a_book_is_known_by_its_number_and_its_short_names() {
        assert_eq!(found("2 Samuel 3:20, 21"), "2 Samuel 3:20–21");
        assert_eq!(found("Second Samuel 3:20"), "2 Samuel 3:20");
        assert_eq!(found("1 John 4:8"), "1 John 4:8");
        assert_eq!(found("2 Tim 4:10"), "2 Timothy 4:10");
        assert_eq!(found("Rev. 21:14"), "Revelation 21:14");
        assert_eq!(found("Song of Solomon 2:1"), "Song of Solomon 2:1");
        assert_eq!(found("…this do in remembrance of me.\nLuke 22:19"), "Luke 22:19");
    }

    #[test]
    fn a_chapter_alone_is_a_reference() {
        assert_eq!(found("Ps 23"), "Psalm 23");
        assert_eq!(found("Acts 2"), "Acts 2");
    }

    #[test]
    fn a_book_of_one_chapter_takes_a_verse_alone() {
        assert_eq!(found("Jude 3"), "Jude 1:3");
        assert_eq!(found("Philemon 6"), "Philemon 1:6");
        assert_eq!(found("Jude 1:3"), "Jude 1:3");
    }

    #[test]
    fn other_text_is_not_a_reference() {
        assert_eq!(found("he was happy about it"), "none");
        assert_eq!(found("John 99:1"), "none");
        assert_eq!(found("Johnson 3:16"), "none");
        assert_eq!(found("Mark my words"), "none");
        assert_eq!(found(""), "none");
    }
}