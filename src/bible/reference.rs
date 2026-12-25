use super::books::{BOOKS, Book, Passage};
use std::ops::Range;

pub fn find(text: &str) -> Option<Passage> {
    all(text).next().map(|(_, passage)| passage)
}

/// The reference that is all of the text, such as a search for "John 14:12".
pub fn whole(text: &str) -> Option<Passage> {
    let text = text.trim();
    all(text).next().filter(|(at, _)| at.start == 0 && at.end == text.len()).map(|(_, passage)| passage)
}

/// Each reference in the text, with the bytes it takes.
pub fn all(text: &str) -> impl Iterator<Item = (Range<usize>, Passage)> + '_ {
    let mut from = 0;
    std::iter::from_fn(move || {
        let mut before = text[..from].chars().next_back().unwrap_or(' ');
        for (at, c) in text[from..].char_indices() {
            let at = from + at;
            if !before.is_alphanumeric()
                && c.is_alphanumeric()
                && let Some((passage, rest)) = BOOKS.iter().enumerate().find_map(|(book, named)| passage(Scan(&text[at..]), book, named))
            {
                from = text.len() - rest.len();
                return Some((at..from, passage));
            }
            before = c;
        }
        from = text.len();
        None
    })
}

fn passage<'a>(mut scan: Scan<'a>, book: usize, named: &Book) -> Option<(Passage, &'a str)> {
    scan.name(named)?;
    scan.eat(&["."]);
    scan.spaces();
    let first = scan.number()?;
    let verse = scan.attempt(|scan| {
        scan.before_a_verse().then_some(())?;
        scan.number()
    });
    if named.chapters == 1 && verse.is_none() {
        return Some((Passage { book, chapter: 1, verses: vec![first] }, scan.0));
    }
    if first < 1 || first > named.chapters {
        return None;
    }
    let Some(verse) = verse else { return Some((Passage::chapter(book, first), scan.0)) };
    let last = scan.attempt(|scan| {
        scan.spaces();
        scan.eat(&["-", "–", "—"]).then_some(())?;
        scan.spaces();
        scan.number()
    });
    let mut verses: Vec<u16> = (verse..=last.unwrap_or(verse).max(verse)).collect();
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
    Some((Passage { book, chapter: first, verses }, scan.0))
}

#[derive(Clone, Copy)]
struct Scan<'a>(&'a str);

impl Scan<'_> {
    fn attempt<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let from = *self;
        let found = f(self);
        if found.is_none() {
            *self = from;
        }
        found
    }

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

    fn number(&mut self) -> Option<u16> {
        let figures = self.0.find(|c: char| !c.is_ascii_digit()).unwrap_or(self.0.len());
        if !(1..=3).contains(&figures) {
            return None;
        }
        let number = self.0[..figures].parse().ok()?;
        self.0 = &self.0[figures..];
        Some(number)
    }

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
                let written = scan.0;
                scan.eat(&[*name]).then_some(())?;
                let strict = book.short.contains(name) && name.starts_with(char::is_uppercase);
                (!scan.0.starts_with(char::is_alphabetic) && (!strict || written.starts_with(*name) && scan.then_a_verse())).then_some(())
            })
        })
    }

    fn then_a_verse(mut self) -> bool {
        self.eat(&["."]);
        self.spaces();
        self.number().is_some() && self.eat(&[":"]) && self.spaces_then_digit()
    }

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
        assert_eq!(found("Song of Sol. 2:1"), "Song of Solomon 2:1");
        assert_eq!(found("1 Sm 3:1"), "1 Samuel 3:1");
        assert_eq!(found("Phlm 6"), "Philemon 1:6");
        assert_eq!(found("…this do in remembrance of me.\nLuke 22:19"), "Luke 22:19");
    }

    #[test]
    fn a_short_name_that_is_also_a_word_needs_its_capital_and_a_verse() {
        assert_eq!(found("Is. 53:5"), "Isaiah 53:5");
        assert_eq!(found("Is 53:5"), "Isaiah 53:5");
        assert_eq!(found("Am 5:24"), "Amos 5:24");
        assert_eq!(found("1 Pt 3:1"), "1 Peter 3:1");
        for text in ["Is 5 enough?", "it is 5:30", "I am 6:1", "1 pt 3:1", "Is. 53"] {
            assert_eq!(found(text), "none", "{text}");
        }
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
    fn every_reference_in_a_text_is_found_once() {
        let text = "Read John 3:16, 17 and 1 Cor. 13:4-7, then Ps 23.";
        let found: Vec<(&str, String)> = all(text).map(|(at, passage)| (&text[at], passage.label())).collect();
        assert_eq!(found, [("John 3:16, 17", "John 3:16–17".to_string()), ("1 Cor. 13:4-7", "1 Corinthians 13:4–7".to_string()), ("Ps 23", "Psalm 23".to_string())]);
        assert_eq!(all("no references here").count(), 0);
    }

    #[test]
    fn a_reference_is_whole_only_when_it_is_all_of_the_text() {
        assert_eq!(whole(" John 14:12 ").map(|p| p.label()), Some("John 14:12".into()));
        assert_eq!(whole("Psalm 23").map(|p| p.label()), Some("Psalm 23".into()));
        assert_eq!(whole("loyalty John 14:12"), None);
        assert_eq!(whole("John 14:12 greater works"), None);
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